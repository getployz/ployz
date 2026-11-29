//! How `ployz metrics` prints live numbers: one row per metric, summed over every
//! container that answered. A metric no container reported prints as not measured,
//! never as zero.

use std::collections::BTreeMap;

use ployz_core::{QualifiedService, metrics::LiveContainer};

use crate::{handlers::shared::disk::size, sdk::LiveMetrics, ui::Table};

pub(crate) const HISTORY_NOTE: &str = "History is in Ployz Cloud.";
pub(crate) const NOT_ENABLED_NOTE: &str = "Metrics history isn’t enabled on this Cloud.";

pub(crate) fn report(live: &LiveMetrics, subject: &str) -> Table {
    let mut table = Table::new(
        ["METRIC", "NOW"],
        format!("{subject} has no running containers."),
    );
    for line in lines(live) {
        table.row(line);
    }
    table
}

/// [`report`] for several Services, each row led by its Service. A Service with no running
/// container says so in one row.
pub(crate) fn reports<'a>(read: impl IntoIterator<Item = (&'a str, &'a LiveMetrics)>) -> Table {
    let mut table = Table::new(["SERVICE", "METRIC", "NOW"], "");
    for (service, live) in read {
        let lines = lines(live);
        if lines.is_empty() {
            table.row([service.to_owned(), "Containers".to_owned(), "0".to_owned()]);
        }
        for [metric, now] in lines {
            table.row([service.to_owned(), metric, now]);
        }
    }
    table
}

/// Each Service on a Server, its containers there summed, most memory first. Without Cloud
/// nothing names a Namespace's Project and Environment, so the Namespace stands for them.
pub(crate) fn services(live: &LiveMetrics) -> Table {
    let mut summed = BTreeMap::<&QualifiedService, (Option<f64>, Option<u64>)>::new();
    for container in live
        .machines
        .iter()
        .flat_map(|machine| &machine.value.containers)
    {
        let (cpu, memory) = summed.entry(&container.service).or_default();
        if let Some(used) = container.cpu {
            *cpu = Some(cpu.unwrap_or_default() + used);
        }
        if let Some(used) = container.mem_bytes {
            *memory = Some(memory.unwrap_or_default().saturating_add(used));
        }
    }
    let mut rows: Vec<_> = summed.into_iter().collect();
    rows.sort_by_key(|(_, (_, memory))| std::cmp::Reverse(*memory));
    let mut table = Table::new(["NAMESPACE", "SERVICE", "CPU", "MEM"], "");
    for (service, (cpu, memory)) in rows {
        let [cpu, memory] = use_cells(cpu, memory);
        table.row([
            service.namespace.to_string(),
            service.name.to_string(),
            cpu,
            memory,
        ]);
    }
    table
}

/// A Service's CPU and memory as a per-Service table shows them, `-` for no reading.
pub(crate) fn use_cells(cpu: Option<f64>, memory: Option<u64>) -> [String; 2] {
    [
        cpu.map_or_else(|| "-".to_owned(), |cpu| format!("{cpu:.2} vCPU")),
        memory.map_or_else(|| "-".to_owned(), size),
    ]
}

/// One `[METRIC, NOW]` line per metric, none when no container answered.
fn lines(live: &LiveMetrics) -> Vec<[String; 2]> {
    let containers: Vec<&LiveContainer> = live
        .machines
        .iter()
        .flat_map(|machine| &machine.value.containers)
        .collect();
    if containers.is_empty() {
        return Vec::new();
    }
    let sum = |read: fn(&LiveContainer) -> Option<u64>| {
        containers
            .iter()
            .filter_map(|container| read(container))
            .reduce(u64::saturating_add)
    };
    let cpu = containers
        .iter()
        .filter_map(|container| container.cpu)
        .reduce(|total, cpu| total + cpu);
    let shown = |value: Option<String>| value.unwrap_or_else(|| "not measured".to_owned());
    let limit = containers
        .iter()
        .map(|container| container.mem_limit)
        .sum::<Option<u64>>();
    let memory = sum(|container| container.mem_bytes).map(|used| match limit {
        Some(limit) => format!("{} / {}", size(used), size(limit)),
        None => size(used),
    });
    let mut lines = vec![["Containers".to_owned(), containers.len().to_string()]];
    lines.push([
        "CPU".to_owned(),
        shown(cpu.map(|cpu| format!("{cpu:.2} vCPU"))),
    ]);
    lines.push(["Memory".to_owned(), shown(memory)]);
    for (metric, read) in [
        (
            "Net in",
            (|container| container.rx) as fn(&LiveContainer) -> Option<u64>,
        ),
        ("Net out", |container| container.tx),
        ("Disk read", |container| container.io_r),
        ("Disk write", |container| container.io_w),
    ] {
        lines.push([format!("{metric} (total)"), shown(sum(read).map(size))]);
    }
    lines
}

#[cfg(test)]
mod tests {
    use ployz_core::{ContainerId, MachineId, MachineSuccess, metrics::MetricsLiveReply};

    use super::*;

    #[test]
    fn a_server_sums_each_service_apart_from_another_project_s_of_the_same_name() {
        let container = |id: char, service: &str, cpu: f64, mem: u64| LiveContainer {
            container_id: ContainerId::parse(id.to_string().repeat(64)).unwrap(),
            service: QualifiedService::parse(service).unwrap(),
            cpu: Some(cpu),
            mem_bytes: Some(mem),
            mem_limit: None,
            rx: None,
            tx: None,
            io_r: None,
            io_w: None,
        };
        let live = LiveMetrics {
            machines: vec![MachineSuccess {
                machine_id: MachineId::parse("a".repeat(32)).unwrap(),
                value: MetricsLiveReply {
                    containers: vec![
                        container('b', "shop-production/web", 0.25, 100_000_000),
                        container('c', "blog-production/web", 0.5, 300_000_000),
                        container('d', "shop-production/web", 0.25, 100_000_000),
                    ],
                },
            }],
            unanswered: Vec::new(),
        };
        let mut printed = Vec::new();
        services(&live).write(&mut printed, true).unwrap();
        let printed = String::from_utf8(printed).unwrap();
        let rows: Vec<Vec<&str>> = printed
            .lines()
            .skip(1)
            .map(|line| line.split_whitespace().collect())
            .collect();
        assert_eq!(
            rows,
            [
                vec!["blog-production", "web", "0.50", "vCPU", "300", "MB"],
                vec!["shop-production", "web", "0.50", "vCPU", "200", "MB"],
            ]
        );
    }
}
