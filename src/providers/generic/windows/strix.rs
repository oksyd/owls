use super::{Inventory, Snapshot, now_ms, reading, win32};

const SOURCE: &str = "LibreHardwareMonitor WMI";

pub(super) struct Sample {
    board: String,
    timestamp: u64,
    channels: Vec<win32::strix::Channel>,
}

pub(super) fn publish(state: &mut Snapshot, cache: &mut Inventory<Sample>) {
    if !crate::core::strix(state) {
        return;
    }
    let board = state.motherboard.model.clone();
    let Some(sample) = cache.refresh(2, move || Sample {
        timestamp: now_ms(),
        channels: win32::strix::read(&board),
        board,
    }) else {
        return;
    };
    if sample.board != state.motherboard.model || sample.channels.is_empty() {
        return;
    }
    state.controllers.push(SOURCE.into());
    for channel in &sample.channels {
        let mut sensor = reading(
            &channel.id,
            "motherboard",
            &channel.name,
            channel.kind,
            channel.unit,
            SOURCE,
            Some(channel.value),
        );
        sensor.timestamp = sample.timestamp;
        state.sensors.push(sensor);
    }
}
