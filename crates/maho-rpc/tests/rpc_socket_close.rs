#![cfg(unix)]
use maho_rpc::rpc_client::RpcSocketClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[tokio::test]
async fn close_response_clears_only_matching_lease() {
    let (client, mut host) = tokio::net::UnixStream::pair().unwrap();
    let mut client = RpcSocketClient::from_stream(client);
    client.frames.session_id = Some("selected".into());
    let serve = async {
        let mut bytes = vec![];
        let mut byte = [0];
        loop {
            host.read_exact(&mut byte).await.unwrap();
            bytes.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(request["type"], "close_session");
        assert_eq!(request["sessionId"], "other");
        host.write_all(b"{\"type\":\"response\",\"id\":\"req_1\",\"success\":true}\n")
            .await
            .unwrap();
    };
    let close = client.close_session(Some("other"), |_| {});
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(close, serve)
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(client.frames.session_id.as_deref(), Some("selected"));
    drop(host);
    client.close_session(None, |_| {}).await.unwrap();
    assert!(client.frames.session_id.is_none());
}

#[tokio::test]
async fn refused_close_preserves_the_current_lease() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let (socket, host) = tokio::net::UnixStream::pair().unwrap();
    let mut client = RpcSocketClient::from_stream(socket);
    client.frames.session_id = Some("selected".into());
    let serve = async {
        let (read, mut write) = host.into_split();
        let mut lines = BufReader::new(read).lines();
        let request: serde_json::Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let response = serde_json::json!({
            "type":"response", "id":request["id"], "success":false,
            "error":"close refused", "errorCode":"busy"
        });
        write
            .write_all(format!("{response}\n").as_bytes())
            .await
            .unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(client.close_session(None, |_| {}), serve)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert_eq!(client.frames.session_id.as_deref(), Some("selected"));
}
