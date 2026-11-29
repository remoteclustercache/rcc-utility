use std::io::{IsTerminal, Write};

use crate::resp_client::RespReply;

pub fn show_progress(line: &str) {
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K{}", line);
        let _ = std::io::stdout().flush();
    }
}

pub fn finish_line(line: &str) {
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K");
    }
    println!("{}", line);
}

pub fn as_integer(reply: &RespReply) -> Result<i64, String> {
    match reply {
        RespReply::Integer(n) => Ok(*n),
        other => Err(format!("expected integer, got {:?}", other)),
    }
}

pub fn as_bulk_string(reply: &RespReply) -> Result<String, String> {
    match reply {
        RespReply::Bulk(Some(bytes)) => Ok(String::from_utf8_lossy(bytes).to_string()),
        other => Err(format!("expected bulk string, got {:?}", other)),
    }
}

// parse `CLUSTER MYID`'s reply (a single bulk string) into the node's id string.
pub fn parse_cluster_myid(reply: RespReply) -> Result<String, String> {
    as_bulk_string(&reply)
}