//! A removed head's slot is taken by the next head added, so add and remove
//! cycles do not exhaust the head capacity, and a viewer follows the change.

use origami_display::v4::sys::{UnixListener, UnixStream};
use origami_display::v4::viewer::Viewer;
use origami_display_producer::reference::PullHost;
use origami_display_producer::{Config, HeadSpec, Producer};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn spec() -> HeadSpec {
    HeadSpec::default()
}

#[test]
fn a_removed_heads_slot_is_reused_and_the_viewer_follows() {
    let dir = std::env::temp_dir().join(format!("head-reuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("d.sock");
    let cfg = Config {
        head_capacity: 2,
        ..Default::default()
    };
    let p = Producer::start(
        cfg,
        UnixListener::bind(&path).unwrap(),
        Box::new(PullHost::new()),
        Producer::waker().unwrap(),
    )
    .unwrap();
    p.with(|e| {
        assert_eq!(e.add_head(spec()).unwrap(), 0);
        assert_eq!(e.add_head(spec()).unwrap(), 1);
        assert!(e.add_head(spec()).is_err());
    });

    let viewer = Arc::new(Viewer::new());
    let stream = UnixStream::connect(&path).unwrap();
    let thread = {
        let v = viewer.clone();
        std::thread::spawn(move || {
            let _ = v.run(stream, &|| {});
        })
    };
    until("two heads", || viewer.heads().len() == 2);

    until("pictures", || viewer.heads().iter().all(|h| h.active));
    for round in 0..5u32 {
        p.with(|e| e.remove_head(0));
        until("head 0 gone", || viewer.heads()[0].width == 0);
        p.with(|e| assert_eq!(e.add_head(spec()).unwrap(), 0, "round {round}"));
        until("head 0 back with a picture", || {
            let heads = viewer.heads();
            heads.len() == 2 && heads[0].width == 256 && heads[0].active
        });
    }

    viewer.close();
    thread.join().unwrap();
    p.stop();
    let _ = std::fs::remove_dir_all(&dir);
}
