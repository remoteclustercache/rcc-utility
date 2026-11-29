mod slots_json;
mod join;
mod replicate;
mod resp_client;
mod slots;
mod takeover;
mod utils;

use std::{
    collections::{HashMap, HashSet},
    env,
};

fn parse_host_port(s: &str) -> Result<(String, u16), String> {
    let (host, port) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("expected \"host:port\", got {:?}", s))?;
    let port: u16 = port
        .parse()
        .map_err(|_| format!("invalid port in {:?}", s))?;
    Ok((host.to_string(), port))
}

#[tokio::main]
async fn main() {
    let mut arg_map = HashMap::new();
    let mut flags = HashSet::new();
    env::args().for_each(|arg| {
        if let Some((k, v)) = arg.split_once("=") {
            arg_map.insert(k.to_string(), v.to_string());
        } else {
            flags.insert(arg.to_string());
        }
    });

    if let Err(err) = process_cmd(arg_map, flags).await {
        eprintln!("{}", err);
        std::process::exit(1);
    }
}

async fn process_cmd(
    arg_map: HashMap<String, String>,
    flags: HashSet<String>,
) -> Result<(), String> {
    let op = arg_map.get("op").expect("expected 'op'");
    match op.as_str() {
        "join" => {
            let source = arg_map
                .get("source")
                .expect("expected 'source' (127.0.0.1:5555)");
            let (s_ip, s_port) = parse_host_port(source)?;
            let target = arg_map
                .get("target")
                .expect("expected 'target' (127.0.0.1:5556)");
            let (t_ip, t_port) = parse_host_port(target)?;
            let slots = arg_map
                .get("slots")
                .expect("expected 'slots' (100 or 100-150)");
            let token = arg_map.get("token");
            let interactive = flags.get("interactive").map_or(false, |_| true);

            join::run_join(&s_ip, s_port, &slots, &t_ip, t_port, token, interactive).await?
        }
        "slots" => {
            let source = arg_map
                .get("source")
                .expect("expected 'source' (127.0.0.1:5555)");
            let (s_ip, s_port) = parse_host_port(source)?;
            let token = arg_map.get("token");
            slots::run_slots(&s_ip, s_port, token).await?
        }
        "slots_json" => {
            let source = arg_map
                .get("source")
                .expect("expected 'source' (127.0.0.1:5555)");
            let (s_ip, s_port) = parse_host_port(source)?;
            let token = arg_map.get("token");

            slots_json::run_slots_json(&s_ip, s_port, token).await?
        }
        "repl_of" => {
            let source = arg_map
                .get("source")
                .expect("expected 'source' (127.0.0.1:5555)");
            let (s_ip, s_port) = parse_host_port(source)?;
            let target = arg_map
                .get("target")
                .expect("expected 'target' (127.0.0.1:5555)");
            let (t_ip, t_port) = parse_host_port(target)?;

            let token = arg_map.get("token");

            replicate::run_replicaof(&s_ip, s_port, &t_ip, t_port, token).await?
        }
        "repl_rem" => {
            let source = arg_map
                .get("source")
                .expect("expected 'source' (127.0.0.1:5555)");
            let (s_ip, s_port) = parse_host_port(source)?;
            let target = arg_map
                .get("target")
                .expect("expected 'target' (127.0.0.1:5555)");
            let (t_ip, t_port) = parse_host_port(target)?;

            let token = arg_map.get("token");

            replicate::run_replremove(&s_ip, s_port, &t_ip, t_port, token).await?
        }
        "takeover" => {
            let replica = arg_map
                .get("replica")
                .expect("expected 'replica' (127.0.0.1:5556)");
            let (r_ip, r_port) = parse_host_port(replica)?;
            let token = arg_map.get("token");

            takeover::run_takeover(&r_ip, r_port, token).await?
        }
        "takeover_resume" => {
            let master = arg_map
                .get("master")
                .expect("expected 'master' (127.0.0.1:5555)");
            let (m_ip, m_port) = parse_host_port(master)?;
            let token = arg_map.get("token");

            takeover::run_takeover_resume(&m_ip, m_port, token).await?
        }
        _ => return Err(format!("invalid op")),
    }

    Ok(())
}
