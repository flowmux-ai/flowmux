// SPDX-License-Identifier: GPL-3.0-or-later
//! A local, single-writer terminal host. No shell is created until the first
//! authenticated frontend arrives. Disconnects release credits, not PTYs.
use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{collections::VecDeque, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc as channel,
    time::timeout,
};

pub type Client = channel::Sender<Vec<u8>>;
const MIB: usize = 1024 * 1024;

#[derive(Default)]
pub struct Sink {
    pub stdio: Option<Box<dyn Write + Send>>,
    pub client: Option<Client>,
    // In memory only. Each surface owns at most 1 MiB, with a shared
    // ceiling of 8 MiB. Never copy the whole tail for a single keystroke.
    tails: HashMap<SurfaceId, VecDeque<u8>>,
    // Only for surfaces whose tail has been cut.
    modes: HashMap<SurfaceId, modes::Modes>,
    limit: usize,
}
// Track modes set by the bytes about to leave the front of a tail.
fn cut(
    modes: &mut HashMap<SurfaceId, modes::Modes>,
    id: SurfaceId,
    tail: &mut VecDeque<u8>,
    n: usize,
) {
    if n == 0 {
        return;
    }
    let m = modes.entry(id).or_default();
    let (a, b) = tail.as_slices();
    let first = n.min(a.len());
    m.feed(&a[..first]);
    m.feed(&b[..n - first]);
    tail.drain(..n);
}
impl Sink {
    pub fn layout(&mut self, pids: &HashMap<SurfaceId, u32>) {
        if self.stdio.is_some() {
            return;
        }
        self.limit = (8 * MIB / pids.len().max(1)).min(MIB);
        self.tails.retain(|id, _| pids.contains_key(id));
        self.modes.retain(|id, _| pids.contains_key(id));
        for id in pids.keys() {
            let tail = self.tails.entry(*id).or_default();
            if tail.len() > self.limit {
                let n = tail.len() - self.limit;
                cut(&mut self.modes, *id, tail, n);
            }
            if tail.capacity() > self.limit {
                tail.shrink_to_fit()
            }
        }
    }
    pub fn frame(&mut self, tag: &[u8], bytes: &[u8]) -> io::Result<bool> {
        let len = ((tag.len() + bytes.len()) as u32).to_le_bytes();
        if let Some(out) = &mut self.stdio {
            out.write_all(&len)?;
            out.write_all(tag)?;
            out.write_all(bytes)?;
            out.flush()?;
            return Ok(true);
        }
        let Some(client) = &self.client else {
            return Ok(false);
        };
        Ok(Self::deliver(client, tag, bytes, &[]))
    }
    fn deliver(client: &Client, tag: &[u8], first: &[u8], second: &[u8]) -> bool {
        let size = tag.len() + first.len() + second.len();
        let len = (size as u32).to_le_bytes();
        let mut frame = Vec::with_capacity(4 + size);
        frame.extend_from_slice(&len);
        frame.extend_from_slice(tag);
        frame.extend_from_slice(first);
        frame.extend_from_slice(second);
        client.blocking_send(frame).is_ok()
    }
    pub fn data(&mut self, id: SurfaceId, tag: &[u8], bytes: &[u8]) -> io::Result<bool> {
        if let Some(tail) = self.tails.get_mut(&id) {
            let skip = bytes.len().saturating_sub(self.limit);
            let part = &bytes[skip..];
            let overflow = (tail.len() + part.len()).saturating_sub(self.limit);
            cut(&mut self.modes, id, tail, overflow);
            if skip > 0 {
                self.modes.entry(id).or_default().feed(&bytes[..skip]);
            }
            if tail.len() + part.len() > tail.capacity() && tail.capacity() * 2 > self.limit {
                tail.reserve_exact(self.limit - tail.len());
            }
            tail.extend(part);
        }
        self.frame(tag, bytes)
    }
    pub fn snapshot(&self, id: SurfaceId) -> Result<Vec<u8>> {
        let tail = self
            .tails
            .get(&id)
            .ok_or_else(|| anyhow!("Terminal closed"))?;
        let (a, b) = tail.as_slices();
        let mut bytes = Vec::with_capacity(tail.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        let Some(modes) = self.modes.get(&id) else {
            return Ok(bytes);
        };
        let mut replay = modes.prefix();
        replay.extend_from_slice(modes::resync(&bytes));
        Ok(replay)
    }
    pub fn reconnect(&mut self, client: Client, layout: &Layout) -> Result<()> {
        self.client = Some(client);
        self.frame(b"J", &serde_json::to_vec(layout)?)?;
        if !self.modes.is_empty() {
            let message = serde_json::json!({
                "error": format!("Earlier terminal output was trimmed in {} tab(s). The shells are still running.", self.modes.len())
            });
            self.frame(b"J", &serde_json::to_vec(&message)?)?;
        }
        // Snapshot and live data share the same lock. A byte belongs either
        // to replay or to the live stream and can never be delivered twice.
        for id in layout.pids.keys() {
            if self.tails.get(id).is_some_and(|v| !v.is_empty()) {
                let bytes = self.snapshot(*id)?;
                if !Self::deliver(
                    self.client.as_ref().unwrap(),
                    format!("R{id}").as_bytes(),
                    &bytes,
                    &[],
                ) {
                    break;
                }
            }
        }
        Ok(())
    }
}

type Auth = Hmac<Sha256>;
async fn authenticate<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, key: &[u8]) -> Result<()> {
    let mut challenge = [0; 32];
    stream.read_exact(&mut challenge).await?;
    let nonce = WorkspaceId::new().0;
    let proof = |role: &[u8]| {
        let mut mac = Auth::new_from_slice(key).unwrap();
        mac.update(role);
        mac.update(&challenge);
        mac.update(nonce.as_bytes());
        mac
    };
    stream.write_all(nonce.as_bytes()).await?;
    stream
        .write_all(&proof(b"host").finalize().into_bytes())
        .await?;
    let mut reply = [0; 32];
    stream.read_exact(&mut reply).await?;
    proof(b"desktop").verify_slice(&reply)?;
    Ok(())
}

pub(super) async fn send(events: &Events, mut event: Event) -> Result<()> {
    loop {
        match events.try_send(event) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => anyhow::bail!("Host ended"),
            Err(mpsc::TrySendError::Full(e)) => {
                event = e;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    events: &Events,
    key: &[u8],
) -> Result<()> {
    timeout(Duration::from_secs(4), authenticate(&mut stream, key)).await??;
    let (client, mut frames) = channel::channel::<Vec<u8>>(64);
    send(events, Event::Attach(client)).await?;
    let (rx, mut tx) = tokio::io::split(stream);
    let read = async {
        let mut input = tokio::io::BufReader::new(rx);
        // A desktop editor update contains every open path. Keep the CLI's
        // smaller request limit separate and drain rejected lines to the next LF.
        let mut line = Vec::new();
        let mut discarding = false;
        loop {
            line.clear();
            let n = (&mut input)
                .take(desktop::MAX_LAYOUT_BYTES + 1)
                .read_until(b'\n', &mut line)
                .await?;
            if n == 0 {
                break;
            }
            if discarding || !line.ends_with(b"\n") {
                if !discarding {
                    send(events, Event::CommandError("Desktop command exceeds 8 MiB")).await?;
                }
                discarding = !line.ends_with(b"\n");
                continue;
            }
            if line == b"{\"op\":\"shutdown\"}\n" {
                send(events, Event::Stop).await?;
                break;
            }
            let event = match String::from_utf8(std::mem::take(&mut line)) {
                Ok(command) => Event::Command(command),
                Err(_) => Event::CommandError("Invalid desktop command encoding"),
            };
            send(events, event).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let write = async {
        while let Some(frame) = frames.recv().await {
            tx.write_all(&frame).await?;
        }
        Ok::<_, io::Error>(())
    };
    tokio::select! {_ = read=>{},_ = write=>{}}
    // The receiver must drop before the next event can wait for a full
    // command queue. Otherwise a blocked writer could stall reconnection.
    drop(frames);
    send(events, Event::Detach).await
}

async fn listen(endpoint: String, events: Events, key: String) -> Result<()> {
    #[cfg(unix)]
    let listener = tokio::net::UnixListener::bind(&endpoint)?;
    #[cfg(windows)]
    let mut listener = tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&endpoint)?;
    if let Ok(control) = std::env::var("FLOWMUX_DESKTOP_SOCKET") {
        let tx = events.clone();
        tokio::spawn(async move {
            if let Err(error) = gateway::listen(control, tx).await {
                eprintln!("CLI endpoint unavailable: {error}");
            }
        });
    }
    loop {
        #[cfg(unix)]
        let stream = listener.accept().await?.0;
        #[cfg(windows)]
        let stream = {
            let accepted = listener.connect().await;
            // Keep one server instance open while Windows completes the
            // cancelled I/O of the old instance after a frontend crash.
            let next = tokio::net::windows::named_pipe::ServerOptions::new()
                .reject_remote_clients(true)
                .create(&endpoint)?;
            let pipe = std::mem::replace(&mut listener, next);
            if let Err(error) = accepted {
                // ERROR_NO_DATA if a client closed before ConnectNamedPipe.
                if error.raw_os_error() == Some(232) {
                    continue;
                }
                return Err(error.into());
            }
            pipe
        };
        let _ = serve(stream, &events, key.as_bytes()).await;
    }
}
pub fn start(endpoint: String, events: Events) -> Result<tokio::runtime::Handle> {
    let key = std::env::var("FLOWMUX_DESKTOP_SECRET")?;
    ensure!(key.len() == 64, "Invalid profile key");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();
    thread::spawn(move || {
        if let Err(error) = runtime.block_on(listen(endpoint, events.clone(), key)) {
            eprintln!("Desktop IPC stopped: {error}");
            let _ = events.send(Event::Stop);
        }
    });
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_is_bounded_and_freed_on_close() {
        let id = SurfaceId::new();
        let mut sink = Sink::default();
        sink.layout(&HashMap::from([(id, 42)]));
        for _ in 0..128 {
            assert!(!sink.data(id, b"D", &[0; 16384]).unwrap());
        }
        sink.data(id, b"D", b"end").unwrap();
        assert_eq!(sink.tails[&id].len(), MIB);
        assert!(sink
            .tails
            .get_mut(&id)
            .unwrap()
            .make_contiguous()
            .ends_with(b"end"));
        let mut pids = HashMap::from([(id, 42)]);
        for n in 1..12 {
            pids.insert(SurfaceId::new(), n);
        }
        sink.layout(&pids);
        for id in pids.keys() {
            for _ in 0..50 {
                sink.data(*id, b"D", &[1; 16384]).unwrap();
            }
        }
        assert!(sink.tails.values().map(VecDeque::capacity).sum::<usize>() <= 8 * MIB);
        sink.layout(&HashMap::new());
        assert!(sink.tails.is_empty());
        assert!(sink.modes.is_empty());
    }
    #[test]
    fn a_cut_tail_replays_a_full_screen_program_on_its_own_screen() {
        let id = SurfaceId::new();
        let mut sink = Sink::default();
        sink.layout(&HashMap::from([(id, 42)]));
        sink.data(id, b"D", b"shell$ \x1b[?1049h\x1b[?1h").unwrap();
        let row = [b'x'; 78]
            .iter()
            .chain(b"\r\n")
            .copied()
            .collect::<Vec<_>>();
        for _ in 0..MIB / row.len() + 8 {
            sink.data(id, b"D", &row[3..]).unwrap();
            sink.data(id, b"D", &row[..3]).unwrap();
        }
        sink.data(id, b"D", b"\x1b[Hvim").unwrap();
        let bytes = sink.snapshot(id).unwrap();
        assert!(bytes.starts_with(b"\x1b[?1h\x1b[?1049h"));
        let size = offline::Size { cols: 8, rows: 2 };
        assert!(offline::screen(size, &bytes).unwrap().starts_with("vim"));
        sink.data(id, b"D", b"\x1b[?1049l").unwrap();
        let back = sink.snapshot(id).unwrap();
        assert!(offline::screen(size, &back).unwrap().trim().is_empty());
    }
}
