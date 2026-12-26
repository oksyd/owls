//! GPU client names are transient. Keep them out of change receipts and previews.
use super::{AdapterClients, ClientRow, GpuClients, model};
use crate::core::{Response, Snapshot};
use serde::Deserialize;
use std::{collections::BTreeMap, num::NonZeroU32};

#[derive(Deserialize)]
struct Client<'a> {
    device: &'a str,
    pid: NonZeroU32,
    #[serde(default)]
    name: &'a str,
    integrated: Option<bool>,
}

pub(super) fn report(state: Option<&Snapshot>, response: &Response) -> GpuClients {
    let failed = |message: &str| GpuClients {
        open: true,
        error: message.into(),
        ..Default::default()
    };
    if !response.success && !response.message.is_empty() {
        return failed(&response.message);
    }
    let Ok(clients) = Vec::<Client>::deserialize(&response.data) else {
        return failed("unavailable");
    };
    if !response.success || clients.iter().any(|c| c.device.trim().is_empty()) {
        return failed("unavailable");
    }

    // Providers cap the list, so a full page cannot imply a complete scan.
    let limited = clients.len() >= 128;
    let integrated_only =
        !limited && !clients.is_empty() && clients.iter().all(|c| c.integrated == Some(true));
    let mut groups = BTreeMap::new();
    for client in clients {
        let (role, rows) = groups
            .entry(client.device)
            .or_insert_with(|| (client.integrated, BTreeMap::new()));
        if *role != client.integrated {
            return failed("unavailable");
        }
        let name = client.name.rsplit(['/', '\\']).next().unwrap_or("").trim();
        let name = if name.chars().any(char::is_control) {
            ""
        } else {
            name
        };
        rows.insert(client.pid, name);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, (role, _))| role.unwrap_or(true));
    let adapters = groups
        .into_iter()
        .enumerate()
        .map(|(index, (id, (role, rows)))| {
            let gpu = state.and_then(|s| s.gpu.iter().find(|g| g.id == id));
            let title = gpu
                .map(|g| g.model.trim())
                .filter(|name| !name.is_empty() && *name != id)
                .map_or_else(|| format!("GPU {}", index + 1), str::to_owned);
            AdapterClients {
                title: title.into(),
                role: match role {
                    Some(false) => "discrete",
                    Some(true) => "integrated",
                    None => "",
                }
                .into(),
                rows: model(rows.into_iter().map(|(pid, name)| ClientRow {
                    name: name.into(),
                    pid: pid.to_string().into(),
                })),
            }
        });
    GpuClients {
        open: true,
        limited,
        integrated_only,
        adapters: model(adapters),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slint::Model;

    #[test]
    fn clients_are_distinct_per_adapter_and_hide_paths_and_device_ids() {
        let mut response = Response::new(0, "OK");
        response.data = json!([
            {"pid": 8, "device": "gpu-a", "integrated": true, "name": "/tmp/player"},
            {"pid": 8, "device": "gpu-b", "integrated": false, "name": r"C:\apps\player"},
            {"pid": 8, "device": "gpu-b", "integrated": false, "name": "player"},
            {"pid": 96, "device": "gpu-b", "integrated": false, "name": "a\nb"}
        ]);
        let report = report(None, &response);
        assert!(!report.integrated_only);
        let groups = report.adapters;
        assert_eq!(groups.row_count(), 2);
        let first = groups.row_data(0).unwrap();
        assert_eq!(first.title, "GPU 1");
        assert_eq!(first.role, "discrete");
        assert_eq!(first.rows.row_count(), 2);
        assert_eq!(first.rows.row_data(0).unwrap().name, "player");
        assert!(first.rows.row_data(1).unwrap().name.is_empty());
        let second = groups.row_data(1).unwrap();
        assert_eq!(second.role, "integrated");
        assert_eq!(second.rows.row_data(0).unwrap().name, "player");
    }

    #[test]
    fn integrated_only_requires_explicit_roles_and_a_complete_list() {
        let mut response = Response::new(0, "OK");
        response.data = json!([{"pid": 7, "device": "gpu-a", "integrated": true}]);
        assert!(report(None, &response).integrated_only);
        response.data = json!([
            {"pid": 7, "device": "gpu-a", "integrated": true},
            {"pid": 8, "device": "gpu-b"}
        ]);
        assert!(!report(None, &response).integrated_only);
        response.data = (1..=128)
            .map(|pid| json!({"pid":pid,"device":"gpu-a","integrated":true}))
            .collect();
        assert!(!report(None, &response).integrated_only);
        response.data = json!([]);
        assert!(!report(None, &response).integrated_only);
    }

    #[test]
    fn invalid_results_do_not_suggest_the_gpu_is_free() {
        let mut response = Response::new(0, "OK");
        for data in [
            json!(null),
            json!([{"pid":0,"device":"gpu"}]),
            json!([{"pid":1}]),
        ] {
            response.data = data;
            assert!(!report(None, &response).error.is_empty());
        }
        response.data = (1..=128)
            .map(|pid| json!({"pid":pid, "device":"gpu"}))
            .collect();
        let result = report(None, &response);
        assert!(result.limited && result.adapters.row_data(0).unwrap().role.is_empty());
    }
}
