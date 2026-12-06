use super::*;

#[test]
fn selection_is_bounded_and_retries_from_stable_cookies() {
    let mut selection = NamePage::new(0, 8);
    for n in 0..1_000_000 {
        selection.push(format!("entry-{n:07}").as_bytes());
        assert!(selection.buffered() <= 9);
    }
    let first = selection.finish().unwrap();
    assert_eq!(first.names.len(), 8);
    assert!(!first.eof);
    let cursor = cookie(&first.names[7]);
    let mut retry = NamePage::new(0, 8);
    let mut next = NamePage::new(cursor as u64, 8);
    for n in (0..1_000_000).rev() {
        let name = format!("entry-{n:07}").into_bytes();
        retry.push(&name);
        next.push(&name);
    }
    assert_eq!(retry.finish().unwrap().names, first.names);
    let second = next.finish().unwrap();
    assert!(second.names.iter().all(|n| cookie(n) > cursor));
}

#[test]
fn collision_at_page_boundary_is_an_error() {
    let a = b"0c8143812f62cc34".to_vec();
    let b = b"409fdf841f164ade".to_vec();
    assert_eq!(cookie(&a), cookie(&b));
    let mut selection = NamePage::new(0, 1);
    selection.push(&a);
    selection.push(&b);
    assert!(selection.finish().is_err());
}

#[test]
fn pages_retry_and_resume_after_deletions() {
    let root = crate::testutil::TempDir::new();
    let path = root.path().join("share");
    std::fs::create_dir(&path).unwrap();
    for n in 0..20 {
        std::fs::write(path.join(format!("entry-{n}")), b"x").unwrap();
    }
    let options = Options {
        path_table: Some(root.path().join("handles")),
        ..Default::default()
    };
    let share = Share::open("s", &path, options).unwrap();
    let dir = share.mount_root(b"/s").unwrap();
    let page = share.read_dir_page(&dir, 0, 4).unwrap();
    assert_eq!(page.entries.len(), 4);
    assert!(!page.eof);
    let names = |page: &crate::fs::DirPage| {
        page.entries
            .iter()
            .map(|e| e.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&share.read_dir_page(&dir, 0, 4).unwrap()),
        names(&page)
    );
    let cursor = page.entries.last().unwrap().cookie;
    for entry in &page.entries {
        std::fs::remove_file(path.join(std::str::from_utf8(&entry.name).unwrap())).unwrap();
    }
    let next = share.read_dir_page(&dir, cursor as u64, 4).unwrap();
    assert!(next.entries.iter().all(|e| e.cookie > cursor));
    let from_start = share.read_dir_page(&dir, 0, 4).unwrap();
    assert_eq!(names(&from_start), names(&next));
    let mut cursor = cursor as u64;
    let mut total = 4;
    loop {
        let page = share.read_dir_page(&dir, cursor, 4).unwrap();
        total += page.entries.len();
        if page.eof {
            break;
        }
        cursor = page.entries.last().unwrap().cookie as u64;
    }
    assert_eq!(total, 20);
}

#[test]
fn a_page_only_stats_its_selected_entries() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let root = crate::testutil::TempDir::new();
    let path = root.path().join("share");
    std::fs::create_dir(&path).unwrap();
    for n in 0..128 {
        std::fs::write(path.join(format!("entry-{n}")), b"x").unwrap();
    }
    let stats = Arc::new(AtomicUsize::new(0));
    let seen = stats.clone();
    let options = Options {
        path_table: Some(root.path().join("handles")),
        attr_filter: Some(Box::new(move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
        })),
        ..Default::default()
    };
    let share = Share::open("s", &path, options).unwrap();
    let dir = share.mount_root(b"/s").unwrap();
    stats.store(0, Ordering::Relaxed);
    let page = share.read_dir_page(&dir, 0, 3).unwrap();
    assert_eq!(page.entries.len(), 3);
    assert!(!page.eof);
    assert!(stats.load(Ordering::Relaxed) <= 4);
}

#[test]
fn disappearing_candidates_do_not_cause_unbounded_rescans() {
    use std::cell::Cell;
    let scans = Cell::new(0);
    let stats = Cell::new(0);
    let result = paging::collect_page(
        0,
        4,
        |after, limit| {
            let count = scans.get() + 1;
            scans.set(count);
            if count > 2 {
                return Err(Error::Access);
            }
            let mut page = NamePage::new(after, limit);
            for n in 0..100 {
                page.push(format!("entry-{n:03}").as_bytes());
            }
            page.finish()
        },
        |_| {
            stats.set(stats.get() + 1);
            Err(Error::NotFound)
        },
    );
    assert_eq!(result.unwrap_err(), Error::Io);
    assert!(scans.get() <= 2);
    assert!(stats.get() <= 8);
}

#[test]
fn attribute_errors_are_not_reported_as_end_of_directory() {
    let result = paging::collect_page(
        0,
        4,
        |after, limit| {
            let mut page = NamePage::new(after, limit);
            page.push(b"inaccessible");
            page.finish()
        },
        |_| Err(Error::Access),
    );
    assert_eq!(result.unwrap_err(), Error::Access);
}
