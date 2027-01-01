//! Test-only helpers shared by the unit tests.

use crate::{app::App, ui};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect, widgets::ListState};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Maps a call's `params` to its `result`.
type Reply = Arc<dyn Fn(&serde_json::Value) -> serde_json::Value + Send + Sync>;

/// A minimal local HTTP server standing in for LMS: records every raw request and answers each
/// one with an empty JSON-RPC result, or whatever `start_with`'s function returns for it.
pub struct MockLms {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    held: watch::Sender<bool>,
}

impl MockLms {
    pub async fn start() -> Self {
        Self::start_with(|_| serde_json::json!({})).await
    }

    pub async fn start_with(
        reply: impl Fn(&serde_json::Value) -> serde_json::Value + Send + Sync + 'static,
    ) -> Self {
        let reply: Reply = Arc::new(reply);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests: Arc<Mutex<Vec<String>>> = Default::default();
        let log = requests.clone();
        let (held, is_held) = watch::channel(false);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, log.clone(), is_held.clone(), reply.clone()));
            }
        });
        Self { port, requests, held }
    }

    /// While held, requests are recorded but not answered until `hold(false)`.
    pub fn hold(&self, held: bool) {
        self.held.send_replace(held);
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The JSON-RPC endpoint, as `LmsClient::new` expects it.
    pub fn url(&self) -> String {
        format!("{}/jsonrpc.js", self.base())
    }

    /// Every raw request (headers and body) received so far, in order.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// The `params` of each JSON-RPC call received so far, in order: `[player, [command, ...]]`.
    pub fn calls(&self) -> Vec<serde_json::Value> {
        self.requests()
            .iter()
            .filter_map(|r| serde_json::from_str(r.split_once("\r\n\r\n")?.1).ok())
            .map(|v: serde_json::Value| v["params"].clone())
            .collect()
    }

    /// Wait until `n` JSON-RPC calls have arrived, for handlers that fire requests from spawned
    /// tasks. Panics if they don't show up in time.
    pub async fn wait_for_calls(&self, n: usize) -> Vec<serde_json::Value> {
        for _ in 0..200 {
            if self.calls().len() >= n {
                return self.calls();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("expected {n} calls, got {:?}", self.calls());
    }
}

async fn serve(
    mut stream: TcpStream,
    log: Arc<Mutex<Vec<String>>>,
    mut held: watch::Receiver<bool>,
    reply: Reply,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let params = loop {
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
        let len = head
            .lines()
            .find_map(|l| l.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0usize);
        if body.len() >= len {
            let call: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            log.lock().unwrap().push(text);
            break call["params"].clone();
        }
    };
    let _ = held.wait_for(|held| !held).await;
    let body = serde_json::json!({"result": reply(&params)}).to_string();
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(reply.as_bytes()).await;
}

/// Draw one whole frame.
pub fn render(app: &App, area: Rect) -> Buffer {
    let backend = TestBackend::new(area.width, area.height);
    let mut terminal = Terminal::new(backend).unwrap();
    let (mut side, mut main) = (ListState::default(), ListState::default());
    terminal
        .draw(|f| {
            ui::draw(f, app, None, None, &mut side, &mut main, &mut HashMap::new(), "host", 9000)
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

/// Where `needle` is drawn, as (column, row) of its first cell.
pub fn find(frame: &Buffer, needle: &str) -> Option<(u16, u16)> {
    let (w, h) = (frame.area.width, frame.area.height);
    (0..h).find_map(|y| {
        let cells: Vec<&str> = (0..w).map(|x| frame[(x, y)].symbol()).collect();
        (0..w).find(|&x| cells[x as usize..].concat().starts_with(needle)).map(|x| (x, y))
    })
}
