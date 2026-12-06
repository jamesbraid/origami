use super::*;
use crate::{Config, HeadSpec, Host, Producer};
use std::io::Read;
use std::sync::atomic::Ordering;

#[link(name = "android")]
extern "C" {
    fn AHardwareBuffer_recvHandleFromUnixSocket(
        fd: libc::c_int,
        out: *mut *mut c_void,
    ) -> libc::c_int;
}

struct PushHost;
impl Host for PushHost {}

fn hello() -> Hello {
    Hello {
        major: wire::MAJOR,
        minor: wire::MINOR,
        name: "Android producer test".into(),
        features: 0,
        storage: [
            wire::STORAGE_ANDROID_HARDWARE_BUFFER,
            wire::STORAGE_SHM,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        credit: 1,
        max_width: 4096,
        max_height: 4096,
        max_slot_bytes: 0,
        prev_viewer_id: 0,
        prev_handles_taken: 0,
        prev_session_id: 0,
        offers: vec![wire::Offer {
            name: wire::ANDROID_AHB_EXT.into(),
            version_min: 1,
            version_max: 1,
            payload: vec![],
        }],
    }
}

fn engine() -> (Engine, UnixStream) {
    engine_with_credit(1)
}

fn engine_with_credit(credit: u32) -> (Engine, UnixStream) {
    let mut engine = Engine::new(
        Config::default(),
        Box::new(PushHost),
        Producer::waker().unwrap(),
    )
    .unwrap();
    engine
        .add_head(HeadSpec {
            width: 17,
            height: 5,
            pull: false,
            ..HeadSpec::default()
        })
        .unwrap();
    let (viewer, producer) = UnixStream::pair().unwrap();
    engine.accept(producer);
    let mut request = hello();
    request.credit = credit;
    (&viewer).write_all(&request.encode()).unwrap();
    engine.on_readable(0);
    assert!(engine.viewers[0].closing.is_none());
    (engine, viewer)
}

fn request_frame(engine: &mut Engine, mut viewer: &UnixStream) {
    let (sample, _) = engine.push_begin(0).unwrap();
    engine.push_complete_strided(0, sample, Some(&[42; 340]), 17 * 4);
    viewer
        .write_all(
            &wire::Request {
                head: 0,
                kinds: wire::REQ_FRAME,
                frame_seen: 0,
                cursor_seen: 0,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
    engine.on_readable(0);
}

fn import_one(engine: &mut Engine, mut viewer: &UnixStream) -> u32 {
    let set = &engine.heads[0].sets[0];
    let slot = &set.slots[0];
    let PixelStorage::Android(buffer) = &slot.pixels else {
        panic!("expected an Android hardware buffer");
    };
    let head = engine.viewers[0]
        .out
        .iter()
        .find(|out| out.tag == Tag::Head(0))
        .unwrap();
    assert_eq!(
        wire::Head::decode(&head.bytes).unwrap().stride,
        buffer.stride_bytes()
    );
    let index = engine.viewers[0].android.as_ref().unwrap().index;
    let grant = engine.viewers[0]
        .out
        .iter()
        .find_map(|out| {
            let ty = u16::from_le_bytes(out.bytes[..2].try_into().unwrap());
            (ty == wire::ext_type(index, 1)).then(|| out.fd.as_ref().unwrap())
        })
        .unwrap();
    let mut side = UnixStream::from(grant.handle.try_clone().unwrap());
    side.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut header = [0; 32];
    side.read_exact(&mut header).unwrap();
    assert_eq!(&header[..4], b"OAHB");
    assert_eq!(&header[8..16], &engine.session_id.to_le_bytes());
    assert_eq!(&header[16..24], &u64::from(set.id).to_le_bytes());
    let region = slot.region;
    assert_eq!(&header[24..28], &region.to_le_bytes());
    let mut received = ptr::null_mut();
    // SAFETY: side holds the first NDK transaction and received is writable.
    ndk(unsafe { AHardwareBuffer_recvHandleFromUnixSocket(side.as_raw_fd(), &mut received) })
        .unwrap();
    assert!(!received.is_null());
    // SAFETY: release the reference returned by the receiver.
    unsafe { AHardwareBuffer_release(received) };
    // A real viewer sends this only after Vulkan's initial ownership release.
    let mut msg = Out::new(wire::ext_type(index, 2), wire::F_MUST);
    msg.u64(engine.session_id)
        .u64(u64::from(set.id))
        .u32(region)
        .u32(0);
    viewer.write_all(&msg.finish()).unwrap();
    engine.on_readable(0);
    region
}

fn import_all(engine: &mut Engine, mut viewer: &UnixStream) -> Vec<u32> {
    let set = &engine.heads[0].sets[0];
    let generation = u64::from(set.id);
    let regions: Vec<u32> = set.slots.iter().map(|slot| slot.region).collect();
    let index = engine.viewers[0].android.as_ref().unwrap().index;
    let grant = engine.viewers[0]
        .out
        .iter()
        .find_map(|out| {
            let ty = u16::from_le_bytes(out.bytes[..2].try_into().unwrap());
            (ty == wire::ext_type(index, 1)).then(|| out.fd.as_ref().unwrap())
        })
        .unwrap();
    let mut side = UnixStream::from(grant.handle.try_clone().unwrap());
    side.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    for &region in &regions {
        let mut header = [0; 32];
        side.read_exact(&mut header).unwrap();
        assert_eq!(&header[..4], b"OAHB");
        assert_eq!(&header[16..24], &generation.to_le_bytes());
        assert_eq!(&header[24..28], &region.to_le_bytes());
        let mut received = ptr::null_mut();
        ndk(unsafe { AHardwareBuffer_recvHandleFromUnixSocket(side.as_raw_fd(), &mut received) })
            .unwrap();
        assert!(!received.is_null());
        unsafe { AHardwareBuffer_release(received) };
        let mut ack = Out::new(wire::ext_type(index, 2), wire::F_MUST);
        ack.u64(engine.session_id)
            .u64(generation)
            .u32(region)
            .u32(0);
        viewer.write_all(&ack.finish()).unwrap();
        engine.on_readable(0);
    }
    regions
}

fn publish_changed(engine: &mut Engine, mut viewer: &UnixStream, color: u8, seen: u64) {
    let (sample, _) = engine.push_begin(0).unwrap();
    engine.push_complete_strided(0, sample, Some(&[color; 340]), 17 * 4);
    viewer
        .write_all(
            &wire::Request {
                head: 0,
                kinds: wire::REQ_FRAME,
                frame_seen: seen,
                cursor_seen: 0,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
    engine.on_readable(0);
}

fn begin_drain(engine: &mut Engine, mut viewer: &UnixStream) -> u16 {
    let index = engine.viewers[0].android.as_ref().unwrap().index;
    let mut msg = Out::new(wire::ext_type(index, 3), wire::F_MUST);
    msg.u64(engine.session_id).u64(4);
    viewer.write_all(&msg.finish()).unwrap();
    engine.on_readable(0);
    wire::ext_type(index, 4)
}

fn has_msg(engine: &Engine, ty: u16) -> bool {
    engine.viewers[0]
        .out
        .iter()
        .any(|out| u16::from_le_bytes(out.bytes[..2].try_into().unwrap()) == ty)
}

#[test]
fn android_import_ack_gates_publication_and_drain_cancels_unsent_frame() {
    let (mut engine, viewer) = engine();
    request_frame(&mut engine, &viewer);
    assert!(!has_msg(&engine, wire::ty::FRAME));
    let region = import_one(&mut engine, &viewer);
    assert_eq!(
        engine.viewers[0].heads[0].leases[0]
            .as_ref()
            .unwrap()
            .region,
        region
    );
    assert!(has_msg(&engine, wire::ty::FRAME));
    let drained = begin_drain(&mut engine, &viewer);
    assert!(!has_msg(&engine, wire::ty::FRAME));
    assert!(has_msg(&engine, drained));
}

#[test]
fn android_drain_waits_for_started_lease_to_be_released() {
    let (mut engine, viewer) = engine();
    request_frame(&mut engine, &viewer);
    let region = import_one(&mut engine, &viewer);
    engine.flush(0);
    assert!(engine.viewers[0].heads[0].queued.is_none());
    let drained = begin_drain(&mut engine, &viewer);
    let lease = engine.viewers[0].heads[0].leases[0].as_ref().unwrap();
    assert_eq!(lease.region, region);
    assert!(!has_msg(&engine, drained));
    engine.viewers[0].feedback.as_ref().unwrap().map.store64(
        wire::feedback::HEADER,
        lease.seq,
        Ordering::Release,
    );
    engine.check_android_drains();
    assert!(has_msg(&engine, drained));
}

#[test]
fn android_resize_keeps_leased_old_slots_out_of_the_replacement_pool() {
    let (mut engine, viewer) = engine();
    request_frame(&mut engine, &viewer);
    let old_region = import_one(&mut engine, &viewer);
    engine.flush(0);
    let old_lease = engine.viewers[0].heads[0].leases[0].as_ref().unwrap();
    let (old_set, old_seq) = (old_lease.set, old_lease.seq);

    engine.set_mode(0, 33, 7);
    let new_set = engine.viewers[0].heads[0].set.unwrap();
    assert_ne!(old_set, new_set);
    let still_held = &engine.heads[0].sets[engine.set_ix(0, old_set).unwrap()];
    assert!(still_held.dead);
    assert!(still_held
        .slots
        .iter()
        .any(|slot| slot.region == old_region && slot.lent == 1));
    let replacement = &engine.heads[0].sets[engine.set_ix(0, new_set).unwrap()];
    assert!(replacement
        .slots
        .iter()
        .all(|slot| { slot.region != old_region && !slot.pixels.available(slot.lent) }));

    engine.viewers[0].feedback.as_ref().unwrap().map.store64(
        wire::feedback::HEADER,
        old_seq,
        Ordering::Release,
    );
    engine.refresh_leases(0, 0);
    assert!(engine.set_ix(0, old_set).is_none());
    assert!(!engine.viewers[0].announced.contains(&old_region));
}

#[test]
fn two_credit_viewer_keeps_old_frame_while_producer_advances_and_drains() {
    let (mut engine, viewer) = engine_with_credit(2);
    let regions = import_all(&mut engine, &viewer);
    assert!(regions.len() >= 2);

    publish_changed(&mut engine, &viewer, 42, 0);
    engine.flush(0);
    let first = engine.viewers[0].heads[0].leases[0].as_ref().unwrap();
    let (old_region, old_seq) = (first.region, first.seq);
    let first_serial = engine.viewers[0].heads[0].last_lent;

    publish_changed(&mut engine, &viewer, 43, first_serial);
    engine.flush(0);
    let second = engine.viewers[0].heads[0].leases[1].as_ref().unwrap();
    let (second_region, second_seq) = (second.region, second.seq);
    assert_ne!(old_region, second_region);
    let second_serial = engine.viewers[0].heads[0].last_lent;
    assert!(second_serial > first_serial);
    assert_eq!(
        engine.viewers[0].heads[0].leases[0].as_ref().unwrap().seq,
        old_seq
    );

    engine.viewers[0].feedback.as_ref().unwrap().map.store64(
        wire::feedback::HEADER + 8,
        second_seq,
        Ordering::Release,
    );
    engine.refresh_leases(0, 0);
    publish_changed(&mut engine, &viewer, 44, second_serial);
    engine.flush(0);
    let third = engine.viewers[0].heads[0].leases[1].as_ref().unwrap();
    assert_ne!(third.region, old_region);
    let third_seq = third.seq;
    assert!(engine.viewers[0].heads[0].last_lent > second_serial);

    let drained = begin_drain(&mut engine, &viewer);
    assert!(!has_msg(&engine, drained));
    let feedback = &engine.viewers[0].feedback.as_ref().unwrap().map;
    feedback.store64(wire::feedback::HEADER, old_seq, Ordering::Release);
    feedback.store64(wire::feedback::HEADER + 8, third_seq, Ordering::Release);
    engine.check_android_drains();
    assert!(has_msg(&engine, drained));
}
