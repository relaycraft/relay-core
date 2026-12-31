//! High-throughput HTTPS (HTTP/1.1 + HTTP/2) upstream echo server for TLS MITM benchmarks.
//!
//! Mirrors `benchmarks/rust_echo_server.rs` over TLS so `./benchmarks/bench_minimal.sh --tls`
//! measures RelayCore's real `aws-lc-rs` + `TlsTransport` + `CertificateAuthority` MITM path
//! instead of saturating the single-threaded Python `echo_server.py` (~2.7k req/s ceiling).

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use relay_core_lib::proxy::reverse::load_custom_pem_server_config;
use std::convert::Infallible;
use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const MAX_BODY_KB: usize = 2048;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let port: u16 = env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(19100);
    let cert_path = PathBuf::from(env::var("TLS_CERT").expect("TLS_CERT env var is required"));
    let key_path = PathBuf::from(env::var("TLS_KEY").expect("TLS_KEY env var is required"));

    let mut server_config = (*load_custom_pem_server_config(&cert_path, &key_path)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?)
    .clone();
    if let Ok(alpn) = env::var("TLS_ALPN") {
        let protos: Vec<Vec<u8>> = alpn
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.as_bytes().to_vec())
            .collect();
        if !protos.is_empty() {
            server_config.alpn_protocols = protos;
        }
    }
    let acceptor = TlsAcceptor::from(Arc::new(server_config));

    let payloads: Arc<Vec<Bytes>> = Arc::new(
        (0..=MAX_BODY_KB)
            .map(|kb| {
                let mut body = Vec::with_capacity(kb * 1024);
                let chunk = b"abcdefghijklmnopqrstuvwxyz0123456789";
                let mut written = 0;
                while written < kb * 1024 {
                    let take = chunk.len().min(kb * 1024 - written);
                    body.extend_from_slice(&chunk[..take]);
                    written += take;
                }
                Bytes::from(body)
            })
            .collect(),
    );

    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!("rust TLS echo server listening on https://127.0.0.1:{port}");

    loop {
        let (stream, _) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let payloads = Arc::clone(&payloads);

        tokio::spawn(async move {
            let Ok(tls_stream) = acceptor.accept(stream).await else {
                return;
            };
            let io = TokioIo::new(tls_stream);
            let service = service_fn(move |req: Request<hyper::body::Incoming>| {
                let payloads = Arc::clone(&payloads);
                async move {
                    let path = req.uri().path().to_string();
                    let body = match path.strip_prefix("/payload/") {
                        Some(kb) => {
                            let kb: usize = kb.parse().unwrap_or(1).min(MAX_BODY_KB);
                            payloads[kb].clone()
                        }
                        None => Bytes::from(path.clone()),
                    };
                    let mut resp = Response::new(Full::new(body));
                    *resp.status_mut() = StatusCode::OK;
                    resp.headers_mut()
                        .insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
                    if let Ok(val) = HeaderValue::from_str(&path) {
                        resp.headers_mut().insert("x-echo-target", val);
                    }
                    Ok::<_, Infallible>(resp)
                }
            });
            let _ = auto::Builder::new(TokioExecutor::new())
                .serve_connection(io, service)
                .await;
        });
    }
}
