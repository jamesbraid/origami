//! macOS: Mach send rights, and the bootstrap service a viewer registers a receive port at, since
//! a port cannot ride the Unix socket (`macos.iosurface`). Compiled and run on macOS only.

use crate::lines::Waker;
use mach2::bootstrap::bootstrap_check_in;
use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::{mach_port_deallocate, mach_port_destroy, mach_port_mod_refs};
use mach2::message::{
    mach_msg, mach_msg_base_t, mach_msg_destroy, mach_msg_port_descriptor_t, mach_msg_return_t,
    mach_msg_trailer_t, MACH_MSGH_BITS, MACH_MSGH_BITS_COMPLEX, MACH_MSG_PORT_DESCRIPTOR,
    MACH_MSG_SUCCESS, MACH_MSG_TIMEOUT_NONE, MACH_MSG_TYPE_COPY_SEND, MACH_RCV_MSG,
    MACH_RCV_TOO_LARGE, MACH_SEND_MSG, MACH_SEND_TIMEOUT,
};
use mach2::port::{mach_port_t, MACH_PORT_DEAD, MACH_PORT_NULL, MACH_PORT_RIGHT_SEND};
use mach2::traps::mach_task_self;
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::io;
use std::sync::{Arc, Mutex};

/// `msgh_id` of a viewer's registration and of a slot's port.
const REGISTER: i32 = 0x4453_4d01;
const SLOT: i32 = 0x4453_4d02;
/// A send right as it arrives (`MACH_MSG_TYPE_PORT_SEND`).
const PORT_SEND: u8 = 17;
/// The accept's name field is this long, NUL included.
pub(crate) const SERVICE_BYTES: usize = 64;

extern "C" {
    static bootstrap_port: mach_port_t;
}

/// One send right, deallocated on drop. Never the null or dead port.
pub struct MachPort(mach_port_t);

impl MachPort {
    /// Take ownership of the send right `port` names.
    pub fn from_raw(port: u32) -> io::Result<MachPort> {
        if port == MACH_PORT_NULL || port == MACH_PORT_DEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "null or dead Mach port",
            ));
        }
        Ok(MachPort(port))
    }

    pub fn raw(&self) -> u32 {
        self.0
    }

    /// One more send right on the same port.
    pub fn try_clone(&self) -> io::Result<MachPort> {
        // SAFETY: adds a user reference to a send right this value owns.
        let kr = unsafe { mach_port_mod_refs(mach_task_self(), self.0, MACH_PORT_RIGHT_SEND, 1) };
        if kr == KERN_SUCCESS {
            Ok(MachPort(self.0))
        } else {
            Err(io::Error::other(format!("mach_port_mod_refs: {kr}")))
        }
    }
}

impl Drop for MachPort {
    fn drop(&mut self) {
        // SAFETY: gives back the one send right this value owns.
        unsafe { mach_port_deallocate(mach_task_self(), self.0) };
    }
}

#[repr(C)]
struct RegisterIn {
    base: mach_msg_base_t,
    port: mach_msg_port_descriptor_t,
    token: u64,
    trailer: mach_msg_trailer_t,
}

#[repr(C)]
struct SlotOut {
    base: mach_msg_base_t,
    port: mach_msg_port_descriptor_t,
    region: u32,
    zero: u32,
}

type Registrations = Arc<Mutex<Vec<(u64, MachPort)>>>;

/// The producer's bootstrap service. Registrations arrive on its own thread and wait for the engine.
pub(crate) struct Service {
    pub name: String,
    port: mach_port_t,
    regs: Registrations,
}

impl Service {
    pub fn start(waker: Arc<Waker>) -> Result<Service, String> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let name = format!(
            "org.origami.display.{uid}.{}.{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let c = CString::new(name.as_str()).map_err(|e| e.to_string())?;
        let mut port: mach_port_t = MACH_PORT_NULL;
        // SAFETY: `bootstrap_port` is set at process start and only read; `c` is NUL terminated.
        let kr = unsafe { bootstrap_check_in(bootstrap_port, c.as_ptr(), &mut port) };
        if kr != KERN_SUCCESS {
            return Err(format!("bootstrap_check_in({name}): {kr}"));
        }
        let regs: Registrations = Arc::default();
        let r2 = regs.clone();
        std::thread::Builder::new()
            .name("odp-mach".into())
            .spawn(move || receive(port, r2, waker))
            .map_err(|e| e.to_string())?;
        Ok(Service { name, port, regs })
    }

    pub fn take(&self) -> Vec<(u64, MachPort)> {
        std::mem::take(&mut *self.regs.lock().unwrap())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: the receive right is ours; destroying it ends the receiving thread.
        unsafe { mach_port_destroy(mach_task_self(), self.port) };
    }
}

fn receive(service: mach_port_t, regs: Registrations, waker: Arc<Waker>) {
    loop {
        // SAFETY: an all-zero message is a valid buffer to receive into.
        let mut m: RegisterIn = unsafe { std::mem::zeroed() };
        // SAFETY: `m` holds the largest message accepted, with its trailer.
        let kr: mach_msg_return_t = unsafe {
            mach_msg(
                &mut m.base.header,
                MACH_RCV_MSG,
                0,
                std::mem::size_of::<RegisterIn>() as u32,
                service,
                MACH_MSG_TIMEOUT_NONE,
                MACH_PORT_NULL,
            )
        };
        if kr == MACH_RCV_TOO_LARGE {
            // Destroyed with its rights by the kernel: not a registration.
            continue;
        }
        if kr != MACH_MSG_SUCCESS {
            return;
        }
        let ok = m.base.header.msgh_id == REGISTER
            && m.base.header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
            && m.base.header.msgh_size as usize == std::mem::offset_of!(RegisterIn, trailer)
            && m.base.body.msgh_descriptor_count == 1
            && m.port.type_ == MACH_MSG_PORT_DESCRIPTOR as u8
            && m.port.disposition == PORT_SEND;
        match ok.then(|| MachPort::from_raw(m.port.name)).transpose() {
            Ok(Some(port)) => {
                regs.lock().unwrap().push((m.token, port));
                waker.wake();
            }
            _ => {
                // SAFETY: a received message; this drops whatever rights it carries.
                unsafe { mach_msg_destroy(&mut m.base.header) };
            }
        }
    }
}

/// Send `slot` to a viewer's registered port, never blocking: a full queue is the viewer's fault.
pub(crate) fn send_slot(to: &MachPort, region: u32, slot: &MachPort) -> Result<(), String> {
    // SAFETY: an all-zero message is a valid one to fill in.
    let mut m: SlotOut = unsafe { std::mem::zeroed() };
    m.base.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
    m.base.header.msgh_size = std::mem::size_of::<SlotOut>() as u32;
    m.base.header.msgh_remote_port = to.raw();
    m.base.header.msgh_id = SLOT;
    m.base.body.msgh_descriptor_count = 1;
    m.port.name = slot.raw();
    m.port.disposition = MACH_MSG_TYPE_COPY_SEND as u8;
    m.port.type_ = MACH_MSG_PORT_DESCRIPTOR as u8;
    m.region = region;
    // SAFETY: a complete message of the size it states; a zero timeout never blocks.
    let kr = unsafe {
        mach_msg(
            &mut m.base.header,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            m.base.header.msgh_size,
            0,
            MACH_PORT_NULL,
            0,
            MACH_PORT_NULL,
        )
    };
    if kr == MACH_MSG_SUCCESS {
        Ok(())
    } else {
        Err(format!("mach_msg: {kr}"))
    }
}

struct Viewer {
    token: u64,
    port: Option<MachPort>,
    queue: VecDeque<(u32, MachPort)>,
}

/// The service, and for each connection its registration token, port and the slots waiting for it.
#[derive(Default)]
pub(crate) struct MachState {
    service: Option<Service>,
    viewers: HashMap<u64, Viewer>,
}

impl MachState {
    /// The service's name and the connection's token, starting the service on first use.
    pub fn accept(&mut self, conn: u64, waker: &Arc<Waker>) -> Result<(String, u64), String> {
        if self.service.is_none() {
            self.service = Some(Service::start(waker.clone())?);
        }
        let token = crate::plat::random_u64();
        self.viewers.entry(conn).or_insert(Viewer {
            token,
            port: None,
            queue: VecDeque::new(),
        });
        let v = &self.viewers[&conn];
        Ok((self.service.as_ref().unwrap().name.clone(), v.token))
    }

    /// Queue a slot's port for a connection and send what the viewer can take.
    pub fn queue_slot(&mut self, conn: u64, region: u32, port: MachPort) -> Result<(), String> {
        let v = self
            .viewers
            .get_mut(&conn)
            .ok_or("the viewer was not offered a Mach service")?;
        v.queue.push_back((region, port));
        Self::pump(v)
    }

    /// Match waiting registrations to connections by token; the first send follows.
    pub fn register(&mut self) -> Vec<u64> {
        let Some(s) = &self.service else {
            return vec![];
        };
        let mut failed = vec![];
        for (token, port) in s.take() {
            if let Some((&conn, v)) = self
                .viewers
                .iter_mut()
                .find(|(_, v)| v.token == token && v.port.is_none())
            {
                v.port = Some(port);
                if Self::pump(v).is_err() {
                    failed.push(conn);
                }
            }
        }
        failed
    }

    fn pump(v: &mut Viewer) -> Result<(), String> {
        let Some(to) = &v.port else { return Ok(()) };
        while let Some((region, port)) = v.queue.pop_front() {
            send_slot(to, region, &port)?;
        }
        Ok(())
    }

    /// Drop the slots whose region no longer stands, and connections that ended.
    pub fn prune(&mut self, live: impl Fn(u64) -> bool, announced: impl Fn(u64, u32) -> bool) {
        self.viewers.retain(|&conn, _| live(conn));
        for (&conn, v) in &mut self.viewers {
            v.queue.retain(|(region, _)| announced(conn, *region));
        }
    }
}
