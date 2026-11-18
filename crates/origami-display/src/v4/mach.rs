//! macOS: the viewer's half of `macos.iosurface`, a Mach receive port registered at the producer's
//! bootstrap service. See `docs/interop/display-shm.rst` in the QEMU tree.

use super::regions::PortTable;
use super::session::MachStart;
use super::wire::MachAccept;
use mach2::bootstrap::bootstrap_look_up;
use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::{mach_port_allocate, mach_port_deallocate, mach_port_destroy};
use mach2::message::{
    mach_msg, mach_msg_base_t, mach_msg_destroy, mach_msg_header_t, mach_msg_port_descriptor_t,
    mach_msg_return_t, mach_msg_trailer_t, MACH_MSGH_BITS, MACH_MSGH_BITS_COMPLEX,
    MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND, MACH_RCV_MSG,
    MACH_RCV_TIMED_OUT, MACH_RCV_TIMEOUT, MACH_RCV_TOO_LARGE, MACH_SEND_MSG, MACH_SEND_TIMEOUT,
};
use mach2::port::{mach_port_limits_t, mach_port_t, MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE};
use mach2::traps::mach_task_self;
use std::ffi::CString;
use std::sync::{Arc, Weak};

/// A send right as it arrives (`MACH_MSG_TYPE_PORT_SEND`).
const PORT_SEND: u8 = 17;
const REGISTER: i32 = 0x4453_4d01;
const SLOT: i32 = 0x4453_4d02;
/// `MACH_PORT_LIMITS_INFO`: the queue must hold every slot of a set.
const LIMITS_INFO: i32 = 1;
const QUEUE: u32 = 64;
/// How long the registration may block, and how often the receiver looks to see whether anyone
/// still wants the ports.
const SEND_TIMEOUT_MS: u32 = 2000;
const POLL_MS: u32 = 1000;

extern "C" {
    static bootstrap_port: mach_port_t;
    // mach2 does not bind this one.
    fn mach_port_set_attributes(
        task: mach_port_t,
        name: mach_port_t,
        flavor: i32,
        info: *mut std::ffi::c_void,
        count: u32,
    ) -> i32;
}

#[repr(C)]
struct RegisterOut {
    base: mach_msg_base_t,
    port: mach_msg_port_descriptor_t,
    token: u64,
}

#[repr(C)]
struct SlotIn {
    base: mach_msg_base_t,
    port: mach_msg_port_descriptor_t,
    region: u32,
    zero: u32,
    trailer: mach_msg_trailer_t,
}

/// Gives back a send right this task holds, exactly once per right.
pub fn release(port: u32) {
    if port != MACH_PORT_NULL {
        // SAFETY: the caller owns one send right on `port` and gives it up here.
        unsafe { mach_port_deallocate(mach_task_self(), port) };
    }
}

/// The hook the viewer calls once the producer accepts `macos.iosurface`.
pub fn start() -> MachStart {
    MachStart(Arc::new(register), release)
}

fn register(accept: &MachAccept, ports: Arc<PortTable>) {
    if let Err(why) = try_register(accept, &ports) {
        ports.fail(why);
    }
}

fn try_register(accept: &MachAccept, ports: &Arc<PortTable>) -> Result<(), String> {
    let name = CString::new(accept.service.as_str()).map_err(|_| "bad service name")?;
    let mut service: mach_port_t = MACH_PORT_NULL;
    // SAFETY: `bootstrap_port` is set once at process start and only read; `name` is NUL
    // terminated; `service` is a valid out pointer.
    let kr = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut service) };
    if kr != KERN_SUCCESS {
        return Err(format!("bootstrap_look_up({}): {kr}", accept.service));
    }
    let mut recv: mach_port_t = MACH_PORT_NULL;
    // SAFETY: `recv` is a valid out pointer; the new right is ours.
    let kr = unsafe { mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &mut recv) };
    if kr != KERN_SUCCESS {
        release(service);
        return Err(format!("mach_port_allocate: {kr}"));
    }
    let mut limits = mach_port_limits_t { mpl_qlimit: QUEUE };
    // SAFETY: `recv` is our receive right; `limits` is a one-word `mach_port_limits_t`.
    let kr = unsafe {
        mach_port_set_attributes(
            mach_task_self(),
            recv,
            LIMITS_INFO,
            (&mut limits as *mut mach_port_limits_t).cast(),
            1,
        )
    };
    if kr != KERN_SUCCESS {
        release(service);
        destroy(recv);
        return Err(format!("setting the queue limit: {kr}"));
    }
    // SAFETY: an all-zero `RegisterOut` is a valid message to fill in; every field is plain data.
    let mut m: RegisterOut = unsafe { std::mem::zeroed() };
    m.base.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
    m.base.header.msgh_size = std::mem::size_of::<RegisterOut>() as u32;
    m.base.header.msgh_remote_port = service;
    m.base.header.msgh_id = REGISTER;
    m.base.body.msgh_descriptor_count = 1;
    m.port.name = recv;
    m.port.disposition = MACH_MSG_TYPE_MAKE_SEND as u8;
    m.port.type_ = MACH_MSG_PORT_DESCRIPTOR as u8;
    m.token = accept.token;
    // SAFETY: `m` is a complete message of the size it states; the send never blocks for long.
    let kr = unsafe {
        mach_msg(
            &mut m.base.header,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            m.base.header.msgh_size,
            0,
            MACH_PORT_NULL,
            SEND_TIMEOUT_MS,
            MACH_PORT_NULL,
        )
    };
    release(service);
    if kr != KERN_SUCCESS {
        destroy(recv);
        return Err(format!("registering with the producer: {kr}"));
    }
    let table = Arc::downgrade(ports);
    let spawned = std::thread::Builder::new()
        .name("origami-mach".into())
        .spawn(move || receive(recv, table));
    if let Err(e) = spawned {
        destroy(recv);
        return Err(e.to_string());
    }
    Ok(())
}

fn destroy(port: mach_port_t) {
    // SAFETY: the receive right is ours alone and nothing uses it afterwards.
    unsafe { mach_port_destroy(mach_task_self(), port) };
}

/// Whether `m`, as received, is a slot message with a send right in its descriptor.
fn is_slot(m: &SlotIn) -> bool {
    let h = &m.base.header;
    h.msgh_id == SLOT
        && h.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
        && h.msgh_size as usize == std::mem::offset_of!(SlotIn, trailer)
        && m.base.body.msgh_descriptor_count == 1
        && m.port.type_ == MACH_MSG_PORT_DESCRIPTOR as u8
        && m.port.disposition == PORT_SEND
        && m.port.name != MACH_PORT_NULL
}

/// Take one message from `recv`: a slot is delivered, anything else is destroyed with its rights.
/// An error is a real port error, never an odd message.
fn take_one(recv: mach_port_t, ports: &PortTable) -> Result<(), mach_msg_return_t> {
    // SAFETY: an all-zero `SlotIn` is a valid buffer to receive into.
    let mut m: SlotIn = unsafe { std::mem::zeroed() };
    // SAFETY: `m` is large enough for the message and its trailer.
    let kr = unsafe {
        mach_msg(
            &mut m.base.header as *mut mach_msg_header_t,
            MACH_RCV_MSG | MACH_RCV_TIMEOUT,
            0,
            std::mem::size_of::<SlotIn>() as u32,
            recv,
            POLL_MS,
            MACH_PORT_NULL,
        )
    };
    match kr {
        KERN_SUCCESS => {}
        MACH_RCV_TIMED_OUT => return Ok(()),
        // Bigger than a slot message: without MACH_RCV_LARGE the kernel has destroyed it with its
        // rights, so it is not ours to keep. Go on.
        MACH_RCV_TOO_LARGE => return Ok(()),
        other => return Err(other),
    }
    if is_slot(&m) {
        ports.deliver(m.region, m.port.name);
    } else {
        // SAFETY: a received message; this drops whatever rights it carries.
        unsafe { mach_msg_destroy(&mut m.base.header) };
    }
    Ok(())
}

/// Slot ports arrive here until the session's table is gone.
fn receive(recv: mach_port_t, table: Weak<PortTable>) {
    while let Some(ports) = table.upgrade() {
        if let Err(kr) = take_one(recv, &ports) {
            ports.fail(format!("receiving slot ports: {kr}"));
            break;
        }
    }
    destroy(recv);
}

#[cfg(test)]
mod tests {
    use super::*;
    use mach2::message::MACH_MSG_TYPE_MAKE_SEND_ONCE;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    static RELEASED: AtomicU32 = AtomicU32::new(0);
    fn count(p: u32) {
        RELEASED.fetch_add(p, Ordering::SeqCst);
        release(p);
    }

    /// A receive port of our own with a send right on it, as a producer would hold.
    fn local() -> (mach_port_t, mach_port_t) {
        let mut recv = MACH_PORT_NULL;
        // SAFETY: plain Mach calls on a port made here.
        unsafe {
            assert_eq!(
                mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &mut recv),
                KERN_SUCCESS
            );
            let kr = mach2::mach_port::mach_port_insert_right(
                mach_task_self(),
                recv,
                recv,
                MACH_MSG_TYPE_MAKE_SEND,
            );
            assert_eq!(kr, KERN_SUCCESS);
        }
        (recv, recv)
    }

    fn send(
        to: mach_port_t,
        id: i32,
        region: u32,
        complex: bool,
        disposition: u32,
        with: mach_port_t,
    ) {
        // SAFETY: an all-zero message to fill in.
        let mut m: SlotIn = unsafe { std::mem::zeroed() };
        m.base.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0)
            | if complex { MACH_MSGH_BITS_COMPLEX } else { 0 };
        m.base.header.msgh_size = std::mem::offset_of!(SlotIn, trailer) as u32;
        m.base.header.msgh_remote_port = to;
        m.base.header.msgh_id = id;
        m.base.body.msgh_descriptor_count = u32::from(complex);
        m.port.name = with;
        m.port.disposition = disposition as u8;
        m.port.type_ = MACH_MSG_PORT_DESCRIPTOR as u8;
        m.region = region;
        // SAFETY: a complete message to a port we hold a send right on.
        let kr = unsafe {
            mach_msg(
                &mut m.base.header,
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                m.base.header.msgh_size,
                0,
                MACH_PORT_NULL,
                1000,
                MACH_PORT_NULL,
            )
        };
        assert_eq!(kr, KERN_SUCCESS);
    }

    #[test]
    fn a_receiver_delivers_slots_and_drops_what_is_not_one() {
        let table = PortTable::new(count);
        let (recv, send_to) = local();
        let (carried, _) = local();
        // Not a slot: wrong id, then a right of the wrong kind, then a real slot.
        send(send_to, 0x1234, 9, true, MACH_MSG_TYPE_COPY_SEND, carried);
        send(
            send_to,
            SLOT,
            9,
            true,
            MACH_MSG_TYPE_MAKE_SEND_ONCE,
            carried,
        );
        send(send_to, SLOT, 7, true, MACH_MSG_TYPE_COPY_SEND, carried);
        for _ in 0..3 {
            take_one(recv, &table).expect("a message is not a port error");
        }
        // Only the real one arrived, and the odd ones did not end delivery.
        assert!(table.take_for_test(9).is_err());
        assert_eq!(table.take_for_test(7).unwrap(), carried);
        destroy(recv);
    }
}
