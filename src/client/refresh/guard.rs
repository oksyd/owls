//! Windows display guard protocol. Exercise the failure paths without a screen.
use std::{
    io::Write,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

pub(super) const READY: u8 = 1;
pub(super) const APPLY: u8 = 2;
pub(super) const APPLIED: u8 = 5;

pub(super) fn protect(
    mut output: impl Write,
    events: &Receiver<u8>,
    timeout: Duration,
    apply: impl FnOnce() -> bool,
    confirm: impl FnOnce() -> bool,
    restore: impl FnOnce() -> bool,
) -> u8 {
    let mut signal = |byte| {
        output
            .write_all(&[byte])
            .and_then(|_| output.flush())
            .is_ok()
    };
    let connected = || matches!(events.try_recv(), Err(TryRecvError::Empty));
    if !signal(READY) || events.recv_timeout(timeout) != Ok(APPLY) || !connected() || !apply() {
        // Never restore a mode another application selected before the write.
        return 4;
    }
    if signal(APPLIED) && connected() && confirm() && connected() {
        0
    } else if restore() {
        6
    } else {
        12
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn timeout_or_disconnect_disarms_the_only_writer() {
        let (tx, rx) = channel();
        let disarmed = || {
            protect(
                Vec::new(),
                &rx,
                Duration::ZERO,
                || panic!("unguarded write"),
                || panic!(),
                || panic!(),
            )
        };
        assert_eq!(disarmed(), 4);
        tx.send(APPLY).unwrap();
        drop(tx);
        assert_eq!(disarmed(), 4);
    }

    #[test]
    fn failed_write_does_not_restore_a_third_party_change() {
        let (tx, rx) = channel();
        tx.send(APPLY).unwrap();
        let mut pipe = Vec::new();
        assert_eq!(
            protect(
                &mut pipe,
                &rx,
                Duration::ZERO,
                || false,
                || panic!(),
                || panic!()
            ),
            4
        );
        assert_eq!(pipe, [READY]);
    }

    #[test]
    fn cancellation_and_parent_exit_after_write_require_rollback() {
        for (kept, alive, restored, result) in [
            (true, true, false, 0),
            (false, true, true, 6),
            (true, false, true, 6),
            (false, true, false, 12),
        ] {
            let (tx, rx) = channel();
            tx.send(APPLY).unwrap();
            let mut pipe = Vec::new();
            let mut parent = Some(tx);
            let exit = protect(
                &mut pipe,
                &rx,
                Duration::ZERO,
                || true,
                || {
                    if !alive {
                        parent.take();
                    }
                    kept
                },
                || restored,
            );
            assert_eq!(exit, result);
            assert_eq!(pipe, [READY, APPLIED]);
        }
    }
}
