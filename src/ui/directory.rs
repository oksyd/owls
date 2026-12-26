//! Group only the pages already enabled by the current hardware and service.
use super::{Section, model};

pub fn sections(pages: &[&str]) -> Vec<Section> {
    let mut device = Vec::new();
    let mut rules = Vec::new();
    let mut system = Vec::new();
    for &page in pages {
        match page {
            "monitoring" => system.insert(0, page.into()),
            "performance" | "gpu" | "cooling" | "battery" | "display" | "light" | "input"
            | "firmware" => device.push(page.into()),
            "profiles" | "automation" | "alerts" => rules.push(page.into()),
            _ => system.push(page.into()),
        }
    }
    [("device", device), ("rules", rules), ("system", system)]
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(title, items)| Section {
            title: title.into(),
            items: model(items),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn directory_keeps_each_enabled_page_once_and_omits_empty_groups() {
        let pages = ["board", "cooling", "light", "monitoring", "settings"];
        let groups = sections(&pages);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "device");
        assert_eq!(groups[1].title, "system");
        let entries = groups
            .iter()
            .flat_map(|group| group.items.iter())
            .map(|item| item.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            entries,
            ["cooling", "light", "monitoring", "board", "settings"]
        );
        assert!(sections(&[]).is_empty());
        let rules = sections(&["profiles", "automation", "alerts"]);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].title, "rules");
        assert_eq!(rules[0].items.row_count(), 3);
    }
}
