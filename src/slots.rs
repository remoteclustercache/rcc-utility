use std::collections::BTreeMap;

use crate::{
    resp_client::{RespConn, RespReply},
    utils,
};

pub const SLOT_COUNT: u16 = 16384;

pub async fn run_slots(host: &str, port: u16, token: Option<&String>) -> Result<(), String> {
    let mut conn = RespConn::get_conn(host, port, token).await?;
    let reply = conn
        .call(&[b"CLUSTER", b"SLOTS"])
        .await
        .map_err(|e| format!("CLUSTER SLOTS failed: {}", e))?;
    let table = parse_cluster_slots(reply)?;

    if table.is_empty() {
        println!("no slots assigned");
        return Ok(());
    }

    let ranges: Vec<(SlotNode, u16, u16)> = map_slots_to_nodes(&table);

    if ranges.is_empty() {
        println!("no slots assigned");
        return Ok(());
    }

    let mut by_node: BTreeMap<String, (SlotNode, Vec<(u16, u16)>)> = BTreeMap::new();
    for (slot_node, start, end) in ranges {
        by_node
            .entry(slot_node.node_id.clone())
            .or_insert_with(|| (slot_node.clone(), Vec::new()))
            .1
            .push((start, end));
    }

    let mut total_assigned: u32 = 0;
    for (node_id, (owner, node_ranges)) in &by_node {
        let count: u32 = node_ranges.iter().map(|(s, e)| (*e - *s) as u32 + 1).sum();
        total_assigned += count;
        let ranges_str: Vec<String> = node_ranges
            .iter()
            .map(|(s, e)| {
                if s == e {
                    s.to_string()
                } else {
                    format!("{}-{}", s, e)
                }
            })
            .collect();
        println!(
            "{} ({}:{}) - {} slot(s): {}",
            node_id,
            owner.host,
            owner.port,
            count,
            ranges_str.join(", ")
        );
    }
    println!("total: {} / {} slots assigned", total_assigned, SLOT_COUNT);

    Ok(())
}

pub fn parse_cluster_slots(reply: RespReply) -> Result<Vec<SlotNode>, String> {
    let entries = match reply {
        RespReply::Array(Some(entries)) => entries,
        RespReply::Error(e) => return Err(format!("CLUSTER SLOTS failed: {}", e)),
        other => return Err(format!("unexpected CLUSTER SLOTS reply: {:?}", other)),
    };

    if entries.is_empty() {
        return Ok(Vec::new());
    }

    let mut table: Vec<SlotNode> = vec![
        SlotNode {
            host: String::new(),
            port: 0,
            node_id: String::new()
        };
        SLOT_COUNT as usize
    ];

    for entry in entries {
        let fields = match entry {
            RespReply::Array(Some(f)) if f.len() >= 3 => f,
            other => return Err(format!("unexpected CLUSTER SLOTS range entry: {:?}", other)),
        };

        let start = utils::as_integer(&fields[0])?;
        let end = utils::as_integer(&fields[1])?;
        let master = match &fields[2] {
            RespReply::Array(Some(m)) if m.len() >= 3 => m,
            other => {
                return Err(format!(
                    "unexpected CLUSTER SLOTS master entry: {:?}",
                    other
                ));
            }
        };
        let host = utils::as_bulk_string(&master[0])?;
        let port = utils::as_integer(&master[1])? as u16;
        let node_id = utils::as_bulk_string(&master[2])?;

        for slot in start..=end {
            table[slot as usize] = SlotNode {
                host: host.clone(),
                port,
                node_id: node_id.clone(),
            };
        }
    }

    Ok(table)
}

pub fn set_slot_range_json(start: u16, end: u16, node_id: &str, host: &str, port: u16) -> String {
    format!(
        r#"{{"slot_ranges":[{{"start":{start},"end":{end}}}],"node_id":"{node_id}","address":{{"host":"{host}","port":{port}}}}}"#
    )
}

#[derive(Debug, Clone)]
pub struct SlotNode {
    pub host: String,
    pub port: u16,
    pub node_id: String,
}

pub fn map_slots_to_nodes(slot_node_table: &[SlotNode]) -> Vec<(SlotNode, u16, u16)> {
    let mut ranges = Vec::new();
    if slot_node_table.is_empty() {
        return ranges;
    }

    let mut start: u16 = 0;
    for slot_index in 1..slot_node_table.len() {
        if slot_node_table[slot_index].node_id != slot_node_table[slot_index - 1].node_id {
            ranges.push((
                slot_node_table[start as usize].to_owned(),
                start,
                (slot_index - 1) as u16,
            ));
            start = slot_index as u16;
        }
    }
    ranges.push((
        slot_node_table[start as usize].to_owned(),
        start,
        (slot_node_table.len() - 1) as u16,
    ));

    ranges
}
