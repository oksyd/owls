//! Only the local WMI classes exported by a running LibreHardwareMonitor.
//! https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/tree/v0.9.4/LibreHardwareMonitor/WMI
use super::wmi::{Row, Session};
use windows::core::{Result, w};

mod channels;
pub use channels::Channel;
use channels::{Hardware, Sensor};

fn hardware_row(row: Row) -> Option<Hardware> {
    Some(Hardware {
        id: row.text(w!("Identifier")).ok()?,
        parent: row.text(w!("Parent")).ok()?,
        kind: row.text(w!("HardwareType")).ok()?,
        name: row.text(w!("Name")).ok()?,
    })
}

fn sensor(row: Row) -> Option<Sensor> {
    Some(Sensor {
        id: row.text(w!("Identifier")).ok()?,
        parent: row.text(w!("Parent")).ok()?,
        kind: row.text(w!("SensorType")).ok()?,
        name: row.text(w!("Name")).ok()?,
        index: row.number(w!("Index")).ok()?,
        value: row.real32(w!("Value")).ok()?,
    })
}

fn query(board: &str) -> Result<Vec<Channel>> {
    let session = Session::libre_hardware_monitor()?;
    let hardware = session.query(
        "SELECT * FROM Hardware WHERE HardwareType='Motherboard' OR HardwareType='SuperIO' OR HardwareType='EmbeddedController'",
    )?;
    let Some(devices) = hardware
        .into_iter()
        .map(hardware_row)
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(Vec::new());
    };
    let rows = session.query("SELECT * FROM Sensor WHERE Parent LIKE '/lpc/%'")?;
    Ok(channels::collect(
        board,
        &devices,
        rows.into_iter().filter_map(sensor),
    ))
}

pub fn read(board: &str) -> Vec<Channel> {
    query(board).unwrap_or_default()
}
