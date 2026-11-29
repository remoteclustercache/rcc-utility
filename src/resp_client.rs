use std::io;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

#[derive(Debug, Clone)]
pub enum RespReply {
    SimpleString(String),
    Error(String),
    Integer(i64),
    Bulk(Option<Vec<u8>>),
    Array(Option<Vec<RespReply>>),
}

pub struct RespConn {
    reader: BufReader<OwnedReadHalf>,
    writer: BufWriter<OwnedWriteHalf>,
}

impl RespConn {
    pub async fn get_conn(
        host: &str,
        port: u16,
        token: Option<&String>,
    ) -> Result<RespConn, String> {
        let mut conn = RespConn::connect(host, port)
            .await
            .map_err(|e| format!("connect {}:{} failed: {}", host, port, e))?;

        if let Some(t) = token {
            conn.auth_admin(t)
                .await
                .map_err(|e| format!("AUTH ADMIN to {}:{} failed: {}", host, port, e))?;
        }

        Ok(conn)
    }
    async fn connect(host: &str, port: u16) -> io::Result<Self> {
        
        let port = port.checked_add(10000).unwrap_or(port);
        let tcp = TcpStream::connect((host, port)).await?;
        tcp.set_nodelay(true).ok();
        let (r, w) = tcp.into_split();
        Ok(Self {
            reader: BufReader::new(r),
            writer: BufWriter::new(w),
        })
    }

    async fn auth_admin(&mut self, token: &str) -> io::Result<()> {
        match self.call(&[b"AUTH", b"ADMIN", token.as_bytes()]).await? {
            RespReply::SimpleString(s) if s.eq_ignore_ascii_case("OK") => Ok(()),
            other => Err(io::Error::other(format!("AUTH ADMIN failed: {:?}", other))),
        }
    }

    pub async fn call(&mut self, argv: &[&[u8]]) -> io::Result<RespReply> {
        let mut buf = Vec::new();
        // println!("command");
        // for arg in argv.iter(){
        //     print!("{} ", String::from_utf8_lossy(arg));
        // }
        // println!("");
        buf.extend_from_slice(format!("*{}\r\n", argv.len()).as_bytes());
        for arg in argv {
            buf.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
            buf.extend_from_slice(arg);
            buf.extend_from_slice(b"\r\n");
        }
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        read_reply(&mut self.reader).await
    }

    // call with a timeout, an error reply is Err
    pub async fn call_within(&mut self, argv: &[&[u8]], timeout: Duration) -> Result<RespReply, String> {
        match tokio::time::timeout(timeout, self.call(argv)).await {
            Ok(Ok(RespReply::Error(err))) => Err(err),
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err("timed out".to_string()),
        }
    }
}

async fn read_line<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> io::Result<String> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "connection closed",
        ));
    }
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(line)
}

fn read_reply<'a, R>(
    reader: &'a mut R,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<RespReply>> + Send + 'a>>
where
    R: AsyncBufReadExt + Unpin + Send,
{
    Box::pin(async move {
        let line = read_line(reader).await?;
        let (tag, rest) = line.split_at(1);
        match tag {
            "+" => Ok(RespReply::SimpleString(rest.to_string())),
            "-" => Ok(RespReply::Error(rest.to_string())),
            ":" => rest
                .parse::<i64>()
                .map(RespReply::Integer)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad integer reply")),
            "$" => {
                let len: i64 = rest
                    .parse()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad bulk length"))?;
                if len < 0 {
                    return Ok(RespReply::Bulk(None));
                }
                let mut data = vec![0u8; len as usize];
                tokio::io::AsyncReadExt::read_exact(reader, &mut data).await?;
                let mut crlf = [0u8; 2];
                tokio::io::AsyncReadExt::read_exact(reader, &mut crlf).await?;
                Ok(RespReply::Bulk(Some(data)))
            }
            "*" => {
                let len: i64 = rest
                    .parse()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad array length"))?;
                if len < 0 {
                    return Ok(RespReply::Array(None));
                }
                let mut items = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    items.push(read_reply(reader).await?);
                }
                Ok(RespReply::Array(Some(items)))
            }
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown RESP tag: {:?}", other),
            )),
        }
    })
}
