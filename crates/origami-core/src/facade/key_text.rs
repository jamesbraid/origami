use super::{CoreError, CoreResult, ErrorKind, Machine};
use origami_engine::{InputEvent, Key, RunState};
use std::time::Duration;

const MAX_TEXT_BYTES: usize = 4096;
const CHARACTERS_PER_REPORT: usize = 2;
const REPORT_GAP: Duration = Duration::from_millis(16);

fn position(byte: u8) -> Option<(Key, bool)> {
    use Key::*;
    const LETTERS: [Key; 26] = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    const DIGITS: [Key; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    match byte {
        b'a'..=b'z' => Some((LETTERS[(byte - b'a') as usize], false)),
        b'A'..=b'Z' => Some((LETTERS[(byte - b'A') as usize], true)),
        b'0'..=b'9' => Some((DIGITS[(byte - b'0') as usize], false)),
        b' ' => Some((Space, false)),
        b'\t' => Some((Tab, false)),
        b'\r' | b'\n' => Some((Enter, false)),
        b'-' => Some((Minus, false)),
        b'_' => Some((Minus, true)),
        b'=' => Some((Equal, false)),
        b'+' => Some((Equal, true)),
        b'[' => Some((BracketLeft, false)),
        b'{' => Some((BracketLeft, true)),
        b']' => Some((BracketRight, false)),
        b'}' => Some((BracketRight, true)),
        b'\\' => Some((Backslash, false)),
        b'|' => Some((Backslash, true)),
        b';' => Some((Semicolon, false)),
        b':' => Some((Semicolon, true)),
        b'\'' => Some((Apostrophe, false)),
        b'"' => Some((Apostrophe, true)),
        b'`' => Some((Grave, false)),
        b'~' => Some((Grave, true)),
        b',' => Some((Comma, false)),
        b'<' => Some((Comma, true)),
        b'.' => Some((Period, false)),
        b'>' => Some((Period, true)),
        b'/' => Some((Slash, false)),
        b'?' => Some((Slash, true)),
        b')' => Some((Digit0, true)),
        b'!' => Some((Digit1, true)),
        b'@' => Some((Digit2, true)),
        b'#' => Some((Digit3, true)),
        b'$' => Some((Digit4, true)),
        b'%' => Some((Digit5, true)),
        b'^' => Some((Digit6, true)),
        b'&' => Some((Digit7, true)),
        b'*' => Some((Digit8, true)),
        b'(' => Some((Digit9, true)),
        _ => None,
    }
}

pub fn typed_text_problem(text: &str) -> Option<String> {
    if text.len() > MAX_TEXT_BYTES {
        Some("Text is too long to type at once.".into())
    } else if !text.bytes().all(|byte| position(byte).is_some()) {
        Some("Text contains characters that cannot be typed on the guest keyboard.".into())
    } else {
        None
    }
}

fn plan(text: &str) -> CoreResult<impl Iterator<Item = (Key, bool)> + '_> {
    if let Some(problem) = typed_text_problem(text) {
        return Err(CoreError::new(ErrorKind::Invalid, problem));
    }
    let mut bytes = text.bytes().peekable();
    Ok(std::iter::from_fn(move || {
        let byte = bytes.next()?;
        if byte == b'\r' {
            bytes.next_if_eq(&b'\n');
        }
        Some(position(byte).expect("validated text"))
    }))
}

fn append_character(events: &mut Vec<InputEvent>, (key, shift): (Key, bool)) {
    if shift {
        events.push(InputEvent::Key {
            key: Key::ShiftLeft,
            down: true,
        });
    }
    events.push(InputEvent::Key { key, down: true });
    events.push(InputEvent::Key { key, down: false });
    if shift {
        events.push(InputEvent::Key {
            key: Key::ShiftLeft,
            down: false,
        });
    }
}

impl Machine {
    pub fn type_text(&self, text: &str) -> CoreResult<()> {
        let mut characters = plan(text)?.peekable();
        if characters.peek().is_none() {
            return Ok(());
        }

        let stopped = || CoreError::new(ErrorKind::NotRunning, "the machine is not running");
        let (serial, session) = {
            let run = self.inner.run.lock().unwrap();
            if !self.inner.live(&run) {
                return Err(stopped());
            }
            (run.serial, run.session.clone().ok_or_else(stopped)?)
        };
        self.release_all_keys_for_run(serial, &session)?;

        let mut events = Vec::with_capacity(CHARACTERS_PER_REPORT * 4);
        while characters.peek().is_some() {
            if self.run_serial() != serial
                || matches!(session.status().state, RunState::Exited { .. })
            {
                return Err(stopped());
            }
            for character in characters.by_ref().take(CHARACTERS_PER_REPORT) {
                append_character(&mut events, character);
            }
            session
                .send_input_batch(&events)
                .map_err(CoreError::engine)?;
            events.clear();
            if characters.peek().is_some() {
                std::thread::sleep(REPORT_GAP);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::{Config, Core, CreateRequest, OperationState};
    use origami_engine::fake::{FakeEngine, FakeSession};
    use origami_engine::{
        ConsoleInfo, ConsoleIo, Control, DisplayEndpoint, Facts, MachineId, Session, Stop,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    fn key(key: Key, down: bool) -> InputEvent {
        InputEvent::Key { key, down }
    }

    fn events_for(text: &str) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for character in plan(text).unwrap() {
            append_character(&mut events, character);
        }
        events
    }

    #[test]
    fn maps_shift_punctuation_tab_and_crlf() {
        assert_eq!(
            events_for("aA!\t\r\n"),
            vec![
                key(Key::A, true),
                key(Key::A, false),
                key(Key::ShiftLeft, true),
                key(Key::A, true),
                key(Key::A, false),
                key(Key::ShiftLeft, false),
                key(Key::ShiftLeft, true),
                key(Key::Digit1, true),
                key(Key::Digit1, false),
                key(Key::ShiftLeft, false),
                key(Key::Tab, true),
                key(Key::Tab, false),
                key(Key::Enter, true),
                key(Key::Enter, false),
            ]
        );
        assert!((32..=126).all(|byte| position(byte).is_some()));
    }

    fn started_machine() -> (tempfile::TempDir, Machine, Arc<FakeEngine>) {
        let root = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::new());
        let core = Core::new(Config::new(root.path()), vec![engine.clone()], None).unwrap();
        let prom = root.path().join("prom.bin");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let create = core
            .create_machine(CreateRequest {
                name: "text".into(),
                offering: "fake.1".into(),
                boot_prom: Some(prom),
                ..Default::default()
            })
            .unwrap();
        let wait = Some(Duration::from_secs(60));
        assert_eq!(create.wait(wait), OperationState::Succeeded);
        let machine_key = create.result_machine().unwrap();
        let machine = core.open_machine(&machine_key).unwrap();
        assert_eq!(
            machine.start().unwrap().wait(wait),
            OperationState::Succeeded
        );
        (root, machine, engine)
    }

    struct RecordingSession {
        guest: Arc<FakeSession>,
        sent: Mutex<Vec<(Instant, Vec<InputEvent>)>>,
    }

    impl Session for RecordingSession {
        fn id(&self) -> MachineId {
            self.guest.id()
        }

        fn display(&self) -> DisplayEndpoint {
            self.guest.display()
        }

        fn consoles(&self) -> Vec<ConsoleInfo> {
            self.guest.consoles()
        }

        fn open_console(&self, name: &str) -> origami_engine::Result<Box<dyn ConsoleIo>> {
            self.guest.open_console(name)
        }

        fn control(&self, control: Control) -> origami_engine::Result<()> {
            self.guest.control(control)
        }

        fn send_input(&self, events: &[InputEvent]) -> origami_engine::Result<()> {
            self.sent
                .lock()
                .unwrap()
                .push((Instant::now(), events.to_vec()));
            self.guest.send_input(events)
        }

        fn media(&self, drive: &str, image: Option<&Path>) -> origami_engine::Result<()> {
            self.guest.media(drive, image)
        }

        fn screendump(&self, head: usize, path: &Path) -> origami_engine::Result<()> {
            self.guest.screendump(head, path)
        }

        fn stop(&self, how: Stop) -> origami_engine::Result<()> {
            self.guest.stop(how)
        }

        fn status(&self) -> Facts {
            self.guest.status()
        }
    }

    #[test]
    fn types_complete_character_batches_at_a_limited_rate() {
        let (_root, machine, engine) = started_machine();
        let recording = Arc::new(RecordingSession {
            guest: engine.session_in(Path::new(machine.key())).unwrap(),
            sent: Mutex::default(),
        });
        machine.inner.run.lock().unwrap().session = Some(recording.clone());

        machine.type_text("A\r\n!bZ").unwrap();

        let sent = recording.sent.lock().unwrap();
        let expected = ["A\r\n", "!b", "Z"];
        assert_eq!(sent.len(), expected.len());
        for ((_, events), characters) in sent.iter().zip(expected) {
            assert_eq!(*events, events_for(characters));
        }
        for pair in sent.windows(2) {
            assert!(pair[1].0.duration_since(pair[0].0) >= Duration::from_millis(16));
        }
    }

    #[test]
    fn text_release_keeps_keys_held_in_a_replacement_run() {
        use crate::facade::StopKind;

        let (_root, machine, engine) = started_machine();
        let (serial, original) = {
            let run = machine.inner.run.lock().unwrap();
            (run.serial, run.session.clone().unwrap())
        };

        let wait = Some(Duration::from_secs(60));
        assert_eq!(
            machine.stop(StopKind::Clean).unwrap().wait(wait),
            OperationState::Succeeded
        );
        assert_eq!(
            machine.start().unwrap().wait(wait),
            OperationState::Succeeded
        );
        let replacement = engine.session_in(Path::new(machine.key())).unwrap();
        machine.send_key(Key::ControlLeft, true).unwrap();

        let result = machine.release_all_keys_for_run(serial, &original);
        assert_eq!(replacement.input(), vec![key(Key::ControlLeft, true)]);
        assert_eq!(result.unwrap_err().kind, ErrorKind::NotRunning);
        assert_eq!(machine.release_all_keys().unwrap(), 1);
        assert_eq!(
            replacement.input(),
            vec![key(Key::ControlLeft, true), key(Key::ControlLeft, false)]
        );
    }

    #[test]
    fn rejects_unmapped_and_oversized_text_before_any_input() {
        let (_root, machine, engine) = started_machine();
        let session = engine.session_in(Path::new(machine.key())).unwrap();
        assert!(machine.type_text("abcé").is_err());
        assert!(machine.type_text("abc\u{1}").is_err());
        assert!(machine.type_text(&"a".repeat(MAX_TEXT_BYTES + 1)).is_err());
        assert!(session.input().is_empty());
        machine.send_key(Key::ControlLeft, true).unwrap();
        assert!(machine.type_text("abcé").is_err());
        assert_eq!(session.input(), vec![key(Key::ControlLeft, true)]);
        machine.type_text("aA").unwrap();
        let mut expected = vec![key(Key::ControlLeft, true), key(Key::ControlLeft, false)];
        expected.extend(events_for("aA"));
        assert_eq!(session.input(), expected);
    }
}
