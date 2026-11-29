use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    resp_client::{RespConn, RespReply},
    utils,
};

// a call to a paused or dead node never answers, bounded
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
// the paused master asks the replica every 5s, a COMMIT after that finds the takeover cancelled
const CATCH_UP_DEADLINE: Duration = Duration::from_secs(4);

async fn connect(host: &str, port: u16, token: Option<&String>) -> Result<RespConn, String> {
    match tokio::time::timeout(CALL_TIMEOUT, RespConn::get_conn(host, port, token)).await {
        Ok(conn) => conn,
        Err(_) => Err(format!("connect {}:{} timed out", host, port)),
    }
}

// an election answers once the promotion is committed in the raft log, without a quorum of the raft
// voters it waits for them
const PROMOTE_TIMEOUT: Duration = Duration::from_secs(30);


// `CLUSTER TAKEOVER REPLICA STATUS`, `key:value` lines
async fn replica_status(conn: &mut RespConn) -> Result<HashMap<String, String>, String> {
    let reply = conn.call_within(&[b"CLUSTER", b"TAKEOVER", b"REPLICA", b"STATUS"], CALL_TIMEOUT).await?;
    Ok(utils::as_bulk_string(&reply)?
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect())
}

fn offsets_of(status: &HashMap<String, String>) -> Vec<u64> {
    status
        .get("offsets")
        .map(|o| o.split(',').filter_map(|v| v.parse().ok()).collect())
        .unwrap_or_default()
}

fn split_addr(addr: &str) -> Option<(String, u16)> {
    let (host, port) = addr.rsplit_once(':')?;
    Some((host.to_string(), port.parse().ok()?))
}

// `rcc-cli op=takeover replica=<host:port>`
// master up    -   the master's client writes pause, the replica catches up to its offsets and
//                  promotes, the master is demoted, no acked write is lost
// master down  -   the failover runs on the replica now, outranked or refused there each sibling is
//                  asked in turn, without a raft quorum the promotion waits for the voters to restart
pub async fn run_takeover(host: &str, port: u16, token: Option<&String>) -> Result<(), String> {
    let mut replica = connect(host, port, token).await?;
    let status = replica_status(&mut replica)
        .await
        .map_err(|e| format!("CLUSTER TAKEOVER REPLICA STATUS on {}:{} failed: {}", host, port, e))?;
    if status.get("role").map(String::as_str) != Some("replica") {
        return Err(format!("{}:{} is not a replica", host, port));
    }
    let replica_id = status.get("id").cloned().unwrap_or_default();
    let master_id = status
        .get("master_id")
        .cloned()
        .ok_or_else(|| format!("{}:{} doesn't know its master", host, port))?;
    let (m_host, m_port) = status
        .get("master_addr")
        .and_then(|a| split_addr(a))
        .ok_or_else(|| format!("{}:{} doesn't know its master's address", host, port))?;

    let master = match connect(&m_host, m_port, token).await {
        Ok(mut master) => match master.call_within(&[b"PING"], CALL_TIMEOUT).await {
            Ok(_) => Some(master),
            Err(_) => None,
        },
        Err(_) => None,
    };
    match master {
        Some(master) => live_takeover(replica, master, &replica_id, &master_id, host, port, &m_host, m_port).await,
        None => {
            println!("takeover: master {} ({}:{}) is down", master_id, m_host, m_port);
            down_takeover(replica, &status, host, port, token).await
        }
    }
}

async fn live_takeover(
    mut replica: RespConn,
    mut master: RespConn,
    replica_id: &str,
    master_id: &str,
    host: &str,
    port: u16,
    m_host: &str,
    m_port: u16,
) -> Result<(), String> {
    // this takeover's id, the replica's PREPARE expiry and the master's TAKEOVER STATE only act on it
    let tr_id = uuid::Uuid::new_v4().to_string();
    replica
        .call_within(
            &[b"CLUSTER", b"TAKEOVER", b"REPLICA", b"PREPARE", master_id.as_bytes(), tr_id.as_bytes()],
            CALL_TIMEOUT,
        )
        .await
        .map_err(|e| format!("PREPARE on {}:{} failed: {}", host, port, e))?;

    let reply = master
        .call_within(&[b"CLUSTER", b"TAKEOVER", b"MASTER", b"PAUSE", replica_id.as_bytes(), tr_id.as_bytes()], CALL_TIMEOUT)
        .await
        .map_err(|e| format!("TAKEOVER MASTER PAUSE on {}:{} failed: {}", m_host, m_port, e))?;
    let target: Vec<u64> = match reply {
        RespReply::Array(Some(items)) => items
            .iter()
            .map(|i| utils::as_integer(i).map(|v| v as u64))
            .collect::<Result<_, _>>()?,
        other => return Err(format!("TAKEOVER MASTER PAUSE: unexpected reply {:?}", other)),
    };
    println!("takeover: master {}:{} paused client writes at offsets {:?}", m_host, m_port, target);

    let started = Instant::now();
    loop {
        let status = replica_status(&mut replica).await?;
        let applied = offsets_of(&status);
        if applied.len() == target.len() && applied.iter().zip(&target).all(|(a, t)| a >= t) {
            break;
        }
        if started.elapsed() > CATCH_UP_DEADLINE {
            return Err(format!(
                "takeover: {}:{} applied {:?}, not the master's {:?} within {:?} - not promoted, the master \
                 resumes its writes in a few seconds",
                host, port, applied, target, CATCH_UP_DEADLINE
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("takeover: {}:{} caught up in {:?}", host, port, started.elapsed());

    let mut argv: Vec<Vec<u8>> = vec![
        b"CLUSTER".to_vec(),
        b"TAKEOVER".to_vec(),
        b"REPLICA".to_vec(),
        b"COMMIT".to_vec(),
        master_id.as_bytes().to_vec(),
        tr_id.as_bytes().to_vec(),
    ];
    argv.extend(target.iter().map(|o| o.to_string().into_bytes()));
    let argv: Vec<&[u8]> = argv.iter().map(|a| a.as_slice()).collect();
    replica.call_within(&argv, CALL_TIMEOUT).await.map_err(|e| {
        format!("COMMIT on {}:{} failed: {} - the master resumes its writes in a few seconds", host, port, e)
    })?;

    // the replica's REPLPROMOTE demotes the master
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if let Ok(status) = replica_status(&mut master).await {
            if status.get("role").map(String::as_str) == Some("replica") {
                utils::finish_line(&format!(
                    "takeover: {}:{} is the master, {}:{} its replica",
                    host, port, m_host, m_port
                ));
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "takeover: {}:{} promoted, but {}:{} didn't step down within 10s (its writes stay paused until \
         the REPLPROMOTE reaches it)",
        host, port, m_host, m_port
    ))
}

async fn down_takeover(
    mut replica: RespConn,
    status: &HashMap<String, String>,
    host: &str,
    port: u16,
    token: Option<&String>,
) -> Result<(), String> {
    match replica.call_within(&[b"CLUSTER", b"TAKEOVER", b"REPLICA"], PROMOTE_TIMEOUT).await {
        Ok(_) => {
            utils::finish_line(&format!("takeover: {}:{} is the master", host, port));
            return Ok(());
        }
        // the Promote entry needs a majority of the voters, the auto failover goes on once they're back
        Err(err) if err.contains("no raft quorum") || err == "timed out" => {
            return Err(format!(
                "takeover: {}:{} {}\ntakeover: a majority of the raft voters may be down, restart them, the \
                 failover goes on once they're back",
                host, port, err
            ));
        }
        Err(err) => println!("takeover: {}:{} {}", host, port, err),
    }

    // this replica and its siblings
    let mut candidates: Vec<(String, u16)> = vec![(host.to_string(), port)];
    if let Some(siblings) = status.get("siblings") {
        for sibling in siblings.split(',').filter(|s| !s.is_empty()) {
            if let Some((_, addr)) = sibling.split_once('@') {
                if let Some(addr) = split_addr(addr) {
                    candidates.push(addr);
                }
            }
        }
    }

    // outranked or refused here, a sibling may still win the election (the most caught-up one)
    for (c_host, c_port) in candidates.iter().skip(1) {
        let Ok(mut sibling) = RespConn::get_conn(c_host, *c_port, token).await else {
            continue;
        };
        match sibling.call_within(&[b"CLUSTER", b"TAKEOVER", b"REPLICA"], PROMOTE_TIMEOUT).await {
            Ok(_) => {
                utils::finish_line(&format!("takeover: {}:{} is the master (won the election)", c_host, c_port));
                return Ok(());
            }
            Err(err) => println!("takeover: {}:{} {}", c_host, c_port, err),
        }
    }
    // a replica that never completed a sync is never promoted, the master's slots wait for it
    Err("takeover: no replica was promoted, the auto failover keeps trying".to_string())
}

// `rcc-cli op=takeover_resume master=<host:port>`, the replica died after the pause, the master
// resumes its writes unless the replica answers it promoted
pub async fn run_takeover_resume(host: &str, port: u16, token: Option<&String>) -> Result<(), String> {
    let mut master = RespConn::get_conn(host, port, token).await?;
    master
        .call_within(&[b"CLUSTER", b"TAKEOVER", b"MASTER", b"RESUME"], CALL_TIMEOUT)
        .await
        .map_err(|e| format!("TAKEOVER MASTER RESUME on {}:{} failed: {}", host, port, e))?;
    utils::finish_line(&format!("takeover_resume: {}:{} takes client writes again", host, port));
    Ok(())
}
