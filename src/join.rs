use std::time::Duration;

use crate::resp_client::{RespConn, RespReply};
use crate::slots::{self, SLOT_COUNT};
use crate::utils;

// how often the migration's progress is read from the source
const STATUS_POLL: Duration = Duration::from_millis(200);

pub async fn wait_for_input(interactive: bool, txt: &str) -> String {
    if interactive {
        print!("\nPress Enter to {}\n", txt);
        let mut s = String::new();
        std::io::stdin()
            .read_line(&mut s)
            .expect("error reading keyboard");
        return s;
    }
    "".to_owned()
}

// parses "0-100 or 500" into sorted, spread vec
pub fn parse_slot_spec(spec: &str) -> Result<Vec<u16>, String> {
    let mut slots = Vec::new();
    match spec.split_once('-') {
        Some((start, end)) => {
            let start: u16 = start
                .trim()
                .parse()
                .map_err(|_| format!("invalid slot range: {:?}", spec))?;
            let end: u16 = end
                .trim()
                .parse()
                .map_err(|_| format!("invalid slot range: {:?}", spec))?;
            if start > end {
                return Err(format!("invalid slot range (start > end): {:?}", spec));
            }
            if end >= SLOT_COUNT {
                return Err(format!(
                    "slot {} out of range (max {})",
                    end,
                    SLOT_COUNT - 1
                ));
            }
            slots.extend(start..=end);
        }
        None => {
            let slot: u16 = spec
                .parse()
                .map_err(|_| format!("invalid slot: {:?}", spec))?;
            if slot >= SLOT_COUNT {
                return Err(format!(
                    "slot {} out of range (max {})",
                    slot,
                    SLOT_COUNT - 1
                ));
            }
            slots.push(slot);
        }
    };

    slots.sort_unstable();

    if slots.is_empty() {
        return Err("no slots specified".to_string());
    }
    Ok(slots)
}

// the node's raft cluster id (`CLUSTER RAFT STATUS`), None for a standalone node (not in any cluster)
async fn raft_cluster_id(conn: &mut RespConn, name: &str) -> Result<Option<String>, String> {
    let reply = conn
        .call(&[b"CLUSTER", b"RAFT", b"STATUS"])
        .await
        .map_err(|e| format!("CLUSTER RAFT STATUS on {} failed: {}", name, e))?;
    let text = utils::as_bulk_string(&reply)?;
    let id = text
        .lines()
        .find_map(|line| line.trim_end().strip_prefix("cluster_id:"))
        .ok_or(format!("CLUSTER RAFT STATUS on {} has no cluster_id", name))?;
    Ok((id != "-").then(|| id.to_string()))
}

pub async fn run_join(
    source_ip: &str,
    source_port: u16,
    slots_spec: &str,
    target_ip: &str,
    target_port: u16,
    token: Option<&String>,
    interactive: bool,
) -> Result<(), String> {
    let requested_slots = parse_slot_spec(slots_spec)?;

    wait_for_input(interactive, "connect to source node").await;

    let mut source_conn = RespConn::get_conn(source_ip, source_port, token.clone()).await?;
    let reply = source_conn
        .call(&[b"CLUSTER", b"SLOTS"])
        .await
        .map_err(|e| format!("CLUSTER SLOTS failed: {}", e))?;
    println!(
        "retrieved slot node details from {}:{}",
        source_ip, source_port
    );

    let slot_node_table = slots::parse_cluster_slots(reply)?;
    println!("generated slot node table");

    wait_for_input(interactive, "get source node id").await;
    let reply = source_conn
        .call(&[b"CLUSTER", b"MYID"])
        .await
        .map_err(|e| format!("CLUSTER MYID failed: {}", e))?;
    let source_id = utils::parse_cluster_myid(reply)?;
    println!("source node id: {}", source_id);

    println!("requested_slots");
    for requested_slot in requested_slots.iter() {
        //println!("{} ", requested_slot);
        let opt_slot_node = slot_node_table.get(*requested_slot as usize);
        match opt_slot_node {
            Some(slot_node) => {
                if slot_node.host != source_ip || slot_node.port != source_port {
                    return Err(format!(
                        "Slot {} not belongs to source node: {}:{}, slot_node: {}:{}",
                        requested_slot, source_ip, source_port, slot_node.host, slot_node.port
                    ));
                }
            }
            None => {
                return Err(format!("Slot {} not found", requested_slot));
            }
        }
    }

    wait_for_input(interactive, "connect to target node").await;
    let mut target_conn = RespConn::get_conn(target_ip, target_port, token).await?;
    println!("connected to target node");
    wait_for_input(interactive, "get target node id").await;
    let reply = target_conn
        .call(&[b"CLUSTER", b"MYID"])
        .await
        .map_err(|e| format!("CLUSTER MYID failed: {}", e))?;

    let target_id = utils::parse_cluster_myid(reply)?;
    println!("target node id: {}", target_id);

    // a standalone target (every slot its own, in no cluster) joins only empty: its slots go to the
    // cluster's owners and its keys would be dropped, one already in a cluster must be in the source's
    let source_cluster = raft_cluster_id(&mut source_conn, "source").await?;
    match raft_cluster_id(&mut target_conn, "target").await? {
        None => {
            let reply = target_conn
                .call(&[b"DBSIZE"])
                .await
                .map_err(|e| format!("DBSIZE on target failed: {}", e))?;
            let keys = utils::as_integer(&reply)?;
            if keys > 0 {
                return Err(format!(
                    "target {}:{} is a standalone node with {} key(s), it joins a cluster only empty (FLUSHALL it first)",
                    target_ip, target_port, keys
                ));
            }
        }
        Some(target_cluster) if Some(&target_cluster) != source_cluster.as_ref() => {
            return Err(format!(
                "target {}:{} is in another cluster ({}), not the source's ({})",
                target_ip,
                target_port,
                target_cluster,
                source_cluster.as_deref().unwrap_or("standalone")
            ));
        }
        Some(_) => {}
    }

    // the target joins the raft topology as a master (through the source, a member), the leader
    // adds it as a learner, the topology reaches it with the raft log
    wait_for_input(interactive, "add target node to the cluster topology (via source node)").await;
    let target_port_str = target_port.to_string();
    match source_conn
        .call(&[
            b"CLUSTER",
            b"RAFT",
            b"ADDNODE",
            target_id.as_bytes(),
            target_ip.as_bytes(),
            target_port_str.as_bytes(),
        ])
        .await
        .map_err(|e| format!("CLUSTER RAFT ADDNODE failed: {}", e))?
    {
        RespReply::Error(e) => return Err(format!("CLUSTER RAFT ADDNODE failed: {}", e)),
        _ => {}
    }

    println!("target node added to the cluster topology");

    // parse_slot_spec gives one contiguous range
    let (start, end) = (requested_slots[0], requested_slots[requested_slots.len() - 1]);

    // the source copies the slots to the target and forwards their writes, then all of them move
    // in one raft commit, CLUSTER MIGRATE STATUS shows the progress
    wait_for_input(interactive, "start the migration on the source node").await;
    let body = slots::set_slot_range_json(start, end, &target_id, target_ip, target_port);
    if let RespReply::Error(e) = source_conn
        .call(&[b"CLUSTER", b"MIGRATE", b"START", body.as_bytes()])
        .await
        .map_err(|e| format!("CLUSTER MIGRATE START failed: {}", e))?
    {
        return Err(format!("CLUSTER MIGRATE START failed: {}", e));
    }

    loop {
        tokio::time::sleep(STATUS_POLL).await;
        let reply = source_conn
            .call(&[b"CLUSTER", b"MIGRATE", b"STATUS"])
            .await
            .map_err(|e| format!("CLUSTER MIGRATE STATUS failed: {}", e))?;
        let status = utils::as_bulk_string(&reply)?;
        let field = |name: &str| {
            status.lines().find_map(|l| l.trim_end().strip_prefix(name)).unwrap_or("").to_string()
        };
        let phase = field("phase:");
        let line = format!(
            "slots {}-{}: {}, {} key(s) copied, {} byte(s) queued",
            start,
            end,
            phase,
            field("keys_copied:"),
            field("queued_bytes:")
        );
        if phase == "Done" {
            utils::finish_line(&line);
            println!(
                "done: slots {}-{} moved from {}:{} to {}:{}",
                start, end, source_ip, source_port, target_ip, target_port
            );
            return Ok(());
        }
        if phase.starts_with("Failed") {
            utils::finish_line(&line);
            return Err(format!("migration of slots {}-{} failed, the source keeps them", start, end));
        }
        utils::show_progress(&line);
    }
}
