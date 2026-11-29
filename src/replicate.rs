use std::time::{Duration, Instant};

use crate::{
    resp_client::{RespConn, RespReply},
    slots, utils,
};

fn as_sync_progress(reply: RespReply) -> Result<(i64, i64, i64), String> {
    match reply {
        RespReply::Array(Some(items)) if items.len() == 3 => {
            let mut it = items.into_iter();
            let shards_done = utils::as_integer(&it.next().unwrap())?;
            let shards_total = utils::as_integer(&it.next().unwrap())?;
            let bytes_received = utils::as_integer(&it.next().unwrap())?;
            Ok((shards_done, shards_total, bytes_received))
        }
        RespReply::Error(e) => Err(e),
        other => Err(format!("expected 3-element array reply, got {:?}", other)),
    }
}

fn human_bytes(n: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{}{}", v as i64, UNITS[unit])
    } else {
        format!("{:.1}{}", v, UNITS[unit])
    }
}

pub async fn run_replicaof(
    master_host: &str,
    master_port: u16,
    replica_host: &str,
    replica_port: u16,
    token: Option<&String>,
) -> Result<(), String> {
    let mut master = RespConn::get_conn(master_host, master_port, token).await?;
    let reply = master
        .call(&[b"CLUSTER", b"MYID"])
        .await
        .map_err(|e| format!("CLUSTER MYID on master failed: {}", e))?;

    let master_id = utils::as_bulk_string(&reply)?;

    // a master owning no slots can't be replicated (the replica would never find it in the
    // slot table), fail here instead of waiting forever for the sync
    let reply = master
        .call(&[b"CLUSTER", b"SLOTS"])
        .await
        .map_err(|e| format!("CLUSTER SLOTS on master failed: {}", e))?;
    if !slots::parse_cluster_slots(reply)?
        .iter()
        .any(|n| n.node_id == master_id)
    {
        return Err(format!(
            "master {}:{} owns no slots, a replica needs a master with slots (join slots to it first)",
            master_host, master_port
        ));
    }

    let mut replica = RespConn::get_conn(replica_host, replica_port, token).await?;
    let reply = replica
        .call(&[b"CLUSTER", b"MYID"])
        .await
        .map_err(|e| format!("CLUSTER MYID on replica failed: {}", e))?;
    let replica_id = utils::as_bulk_string(&reply)?;

    {
        // `REPLICAOF <host> <port>` no master id needed,
        // replica learns it from `REPLSYNC`'s own `+FULLRESYNC` reply once it connects
        // a standalone replica with keys refuses (it becomes a replica only empty)
        if let RespReply::Error(e) = replica
            .call(&[
                b"REPLICAOF",
                &master_host.as_bytes(),
                master_port.to_string().as_bytes(),
            ])
            .await
            .map_err(|e| format!("REPLICAOF failed: {}", e))?
        {
            return Err(format!("REPLICAOF on {}:{} refused: {}", replica_host, replica_port, e));
        }
    }
    println!(
        "replica {}:{} accepted REPLICAOF - bootstrapping against master {} ({}:{}) in the background",
        replica_host, replica_port, master_id, master_host, master_port
    );

    let mut last_progress_at = Instant::now() - Duration::from_secs(1);
    loop {
        let status = {
            let reply = master
                .call(&[b"CLUSTER", b"REPLSTATUS", &replica_id.as_bytes()])
                .await
                .map_err(|e| format!("REPLSTATUS failed: {}", e))?;
            utils::as_integer(&reply)?
        };

        if last_progress_at.elapsed() >= Duration::from_millis(200) {
            let progress = {
                let reply = replica
                    .call(&[b"CLUSTER", b"SYNCPROGRESS"])
                    .await
                    .map_err(|e| format!("SYNCPROGRESS on replica failed: {}", e))?;
                as_sync_progress(reply).unwrap_or((0, 0, 0))
            };
            let (shards_done, shards_total, bytes_received) = progress;
            if shards_total == 0 {
                utils::show_progress(&format!(
                    "{}:{} awaiting snapshot transfer to begin...",
                    replica_host, replica_port
                ));
            } else {
                utils::show_progress(&format!(
                    "{}:{} resyncing: shard {}/{} ({} received)",
                    replica_host,
                    replica_port,
                    shards_done,
                    shards_total,
                    human_bytes(bytes_received)
                ));
            }

            last_progress_at = Instant::now();
        }

        if status != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    utils::finish_line(&format!(
        "replicaof: {}:{} is now replicating from {}:{}",
        replica_host, replica_port, master_host, master_port
    ));

    Ok(())
}

// the id of the replica at host:port from the master's CLUSTER NODES replica (`slave`) lines
async fn replica_id_from_master(master: &mut RespConn, host: &str, port: u16) -> Result<String, String> {
    let reply = master
        .call(&[b"CLUSTER", b"NODES"])
        .await
        .map_err(|e| format!("CLUSTER NODES on master failed: {}", e))?;
    let nodes = utils::as_bulk_string(&reply)?;
    let slaves: Vec<(&str, &str)> = nodes
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.len() > 2 && fields[2].contains("slave")).then(|| (fields[0], fields[1].split('@').next().unwrap_or("")))
        })
        .collect();
    let exact = format!("{}:{}", host, port);
    let port_suffix = format!(":{}", port);
    if let Some((id, _)) = slaves.iter().find(|(_, addr)| *addr == exact) {
        return Ok(id.to_string());
    }
    let by_port: Vec<&(&str, &str)> = slaves.iter().filter(|(_, addr)| addr.ends_with(&port_suffix)).collect();
    match by_port.as_slice() {
        [(id, _)] => Ok(id.to_string()),
        [] => Err(format!("{}:{} is not a replica of this master", host, port)),
        _ => Err(format!("{}:{} matches several replicas by port, use the exact host", host, port)),
    }
}

pub async fn run_replremove(
    master_host: &str,
    master_port: u16,
    replica_host: &str,
    replica_port: u16,
    token: Option<&String>,
) -> Result<(), String> {
    let mut master = RespConn::get_conn(master_host, master_port, token).await?;

    // a dead replica can't say its id, the master's CLUSTER NODES still lists it (a stale one as
    // `disconnected`), matched by host:port, or by port when only one replica line has it
    let replica_id = match RespConn::get_conn(replica_host, replica_port, token).await {
        Ok(mut replica) => match replica.call(&[b"CLUSTER", b"MYID"]).await {
            Ok(reply) => utils::as_bulk_string(&reply)?,
            Err(_) => replica_id_from_master(&mut master, replica_host, replica_port).await?,
        },
        Err(_) => replica_id_from_master(&mut master, replica_host, replica_port).await?,
    };

    let reply = master
        .call(&[b"CLUSTER", b"REPLREMOVE", &replica_id.as_bytes()])
        .await
        .map_err(|e| format!("REPLREMOVE failed: {}", e))?;
    if let RespReply::Error(err) = reply {
        return Err(format!("replremove: {}:{} not removed: {}", replica_host, replica_port, err));
    }

    utils::finish_line(&format!(
        "replremove: {}:{} ({}) detached from master {}:{}",
        replica_host, replica_port, replica_id, master_host, master_port
    ));

    Ok(())
}
