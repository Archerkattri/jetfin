//! Size limits for public artwork, pack indexes and release metadata.

#[derive(Debug, PartialEq, Eq)]
pub(super) enum BodyError {
    TooLarge,
    Network,
}

pub(super) async fn read_bounded(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, BodyError> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(BodyError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| BodyError::Network)? {
        if chunk.len() > limit - body.len() {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn limit_is_independent_of_chunk_boundaries_and_advertised_size() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        for (headers, payload, expected) in [
            ("Content-Length: 9", "", Err(BodyError::TooLarge)),
            ("Content-Length: 8", "abcdefgh", Ok(b"abcdefgh".to_vec())),
            (
                "Transfer-Encoding: chunked",
                "8\r\nabcdefgh\r\n0\r\n\r\n",
                Ok(b"abcdefgh".to_vec()),
            ),
            (
                "Transfer-Encoding: chunked",
                "1\r\na\r\n7\r\nbcdefgh\r\n0\r\n\r\n",
                Ok(b"abcdefgh".to_vec()),
            ),
            (
                "Transfer-Encoding: chunked",
                "8\r\nabcdefgh\r\n1\r\ni\r\n0\r\n\r\n",
                Err(BodyError::TooLarge),
            ),
            ("Content-Length: 8", "short", Err(BodyError::Network)),
        ] {
            let request = async {
                let response = client.get(&url).send().await.unwrap();
                read_bounded(response, 8).await
            };
            let server = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 2048];
                socket.read_exact(&mut request[..1]).await.unwrap();
                let _ = socket.read(&mut request[1..]).await.unwrap();
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nConnection: close\r\n{headers}\r\n\r\n{payload}"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                socket.shutdown().await.unwrap();
            };
            let (result, _) = tokio::join!(request, server);
            assert_eq!(result, expected, "{headers}");
        }
    }
}
