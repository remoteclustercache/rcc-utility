use crate::resp_client::{RespConn, RespReply};

pub async fn run_slots_json(host: &str, port: u16, token: Option<&String>) -> Result<(), String> {
    let mut conn = RespConn::get_conn(host, port, token).await?;
    let reply = conn
        .call(&[b"CLUSTER", b"SLOTSJSON"])
        .await
        .map_err(|e| format!("CLUSTER SLOTSJSON failed: {}", e))?;
    match reply {
        RespReply::Bulk(Some(bytes)) => {
            println!("{}", String::from_utf8_lossy(&bytes));
            Ok(())
        }
        RespReply::Error(e) => Err(format!("CLUSTER SLOTSJSON failed: {}", e)),
        other => Err(format!("unexpected CLUSTER SLOTSJSON reply: {:?}", other)),
    }
}
