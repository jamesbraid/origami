use origami_display_wire::wire;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    ImportReady { generation: u64, region: u32 },
    Drain(u64),
}

pub(crate) fn message(msg: &[u8], session: u64, local: u8, flags: u16) -> Option<Message> {
    if flags != wire::F_MUST {
        return None;
    }
    let mut fields = wire::Rd::new(msg);
    if fields.u64().ok()? != session {
        return None;
    }
    let serial = fields.u64().ok()?;
    if serial == 0 {
        return None;
    }
    match (local, msg.len()) {
        (2, 32) => {
            let region = fields.u32().ok()?;
            (region != 0 && fields.u32().ok()? == 0).then_some(Message::ImportReady {
                generation: serial,
                region,
            })
        }
        (3, 24) => Some(Message::Drain(serial)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_ready_matches_android_transport() {
        let mut ack = wire::Out::new(wire::ext_type(2, 2), wire::F_MUST);
        ack.u64(42).u64(11).u32(7).u32(0);
        let mut msg = ack.finish();
        assert_eq!(
            message(&msg, 42, 2, wire::F_MUST),
            Some(Message::ImportReady {
                generation: 11,
                region: 7
            })
        );
        assert_eq!(message(&msg, 41, 2, wire::F_MUST), None);
        assert_eq!(message(&msg, 42, 2, wire::F_MUST | wire::F_HANDLE), None);
        msg[28] = 1;
        assert_eq!(message(&msg, 42, 2, wire::F_MUST), None);
    }

    #[test]
    fn drain_requires_nonzero_serial_and_exact_message_length() {
        let mut drain = wire::Out::new(wire::ext_type(2, 3), wire::F_MUST);
        drain.u64(42).u64(9);
        let mut msg = drain.finish();
        assert_eq!(message(&msg, 42, 3, wire::F_MUST), Some(Message::Drain(9)));
        assert_eq!(message(&msg[..23], 42, 3, wire::F_MUST), None);
        msg[16] = 0;
        assert_eq!(message(&msg, 42, 3, wire::F_MUST), None);
    }
}
