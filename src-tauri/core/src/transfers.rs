use std::{
    net::IpAddr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::Serialize;

use crate::library::SharedFile;

/// Oldest finished transfers are dropped beyond this many.
const HISTORY_LIMIT: usize = 100;
/// Weight of the newest sample in the moving average used for speed.
const SPEED_SMOOTHING: f64 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    ToPhone,
    ToLaptop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferState {
    Active,
    /// To the phone: the laptop has sent every byte. To the laptop: the file is saved.
    Completed,
    /// The phone went away. A download may still resume.
    Interrupted,
    /// Sharing was stopped.
    Cancelled,
    /// The laptop couldn't save the file.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    pub id: u64,
    pub direction: Direction,
    pub name: String,
    pub size: u64,
    pub done: u64,
    pub bytes_per_second: u64,
    pub state: TransferState,
    /// Why it failed, for display.
    pub error: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub transfers: Vec<TransferView>,
    /// Whether any device has opened the link in this session.
    pub phone_connected: bool,
}

struct OpenStream {
    id: u64,
    start: u64,
    position: Arc<AtomicU64>,
}

/// One phone downloading or uploading one file.
///
/// Browsers often use several Range requests for a single download, to resume it or to fetch
/// parts in parallel, so this tracks which bytes were sent rather than counting requests.
struct Transfer {
    id: u64,
    direction: Direction,
    /// Empty for uploads.
    file_id: String,
    client: IpAddr,
    name: String,
    size: u64,
    sent: Vec<(u64, u64)>,
    streams: Vec<OpenStream>,
    state: TransferState,
    speed: f64,
    last_done: u64,
    error: Option<&'static str>,
}

impl Transfer {
    fn new(direction: Direction, file: &SharedFile, size: u64, client: IpAddr, stream: OpenStream) -> Self {
        Self {
            id: stream.id,
            direction,
            file_id: file.id.clone(),
            client,
            name: file.name.clone(),
            size,
            sent: Vec::new(),
            streams: vec![stream],
            state: TransferState::Active,
            speed: 0.0,
            last_done: 0,
            error: None,
        }
    }

    fn done(&self) -> u64 {
        let mut ranges = self.sent.clone();
        ranges.extend(self.streams.iter().map(|s| (s.start, s.position.load(Ordering::Relaxed))));
        merge(ranges).iter().map(|(start, end)| end - start).sum()
    }
}

fn merge(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

#[derive(Default)]
struct Inner {
    transfers: Vec<Transfer>,
    next_id: u64,
    phone_connected: bool,
    stopping: bool,
    last_reported: Progress,
}

impl Inner {
    fn next_stream(&mut self, start: u64) -> (OpenStream, Arc<AtomicU64>) {
        let position = Arc::new(AtomicU64::new(start));
        let stream = OpenStream { id: self.next_id, start, position: position.clone() };
        self.next_id += 1;
        (stream, position)
    }

    fn add(&mut self, transfer: Transfer) {
        self.transfers.push(transfer);
        if self.transfers.len() > HISTORY_LIMIT
            && let Some(oldest) = self.transfers.iter().position(|t| t.streams.is_empty())
        {
            self.transfers.remove(oldest);
        }
    }

    fn progress(&self) -> Progress {
        let transfers = self
            .transfers
            .iter()
            .map(|t| TransferView {
                id: t.id,
                direction: t.direction,
                name: t.name.clone(),
                size: t.size,
                done: t.done(),
                bytes_per_second: t.speed as u64,
                state: t.state,
                error: t.error,
            })
            .collect();
        Progress { transfers, phone_connected: self.phone_connected }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Transfers(Arc<Mutex<Inner>>);

impl Transfers {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn mark_phone_connected(&self) {
        self.lock().phone_connected = true;
    }

    /// Records that `client` is being sent `file` from byte `start`.
    pub fn open(&self, file: &SharedFile, size: u64, client: IpAddr, start: u64) -> StreamGuard {
        let mut inner = self.lock();
        let (stream, position) = inner.next_stream(start);
        let stream_id = stream.id;

        let resumable = inner.transfers.iter_mut().find(|t| {
            t.direction == Direction::ToPhone
                && t.file_id == file.id
                && t.client == client
                && t.size == size
                && matches!(t.state, TransferState::Active | TransferState::Interrupted)
        });
        let transfer_id = if let Some(transfer) = resumable {
            if start == 0 && transfer.streams.is_empty() {
                // A fresh download rather than a resumed one.
                transfer.sent.clear();
                transfer.last_done = 0;
            }
            transfer.state = TransferState::Active;
            transfer.streams.push(stream);
            transfer.id
        } else {
            inner.add(Transfer::new(Direction::ToPhone, file, size, client, stream));
            stream_id
        };
        StreamGuard { transfers: self.clone(), transfer_id, stream_id, position }
    }

    /// Records that `client` started uploading a file.
    pub fn open_upload(&self, name: &str, size: u64, client: IpAddr) -> UploadGuard {
        let mut inner = self.lock();
        let (stream, position) = inner.next_stream(0);
        let id = stream.id;
        let file = SharedFile { id: String::new(), name: name.to_owned(), size };
        inner.add(Transfer::new(Direction::ToLaptop, &file, size, client, stream));
        UploadGuard { transfers: self.clone(), id, position, outcome: None }
    }

    fn close_upload(&self, id: u64, outcome: Option<Result<String, &'static str>>) {
        let mut inner = self.lock();
        let stopping = inner.stopping;
        let Some(transfer) = inner.transfers.iter_mut().find(|t| t.id == id) else { return };
        transfer.sent = vec![(0, transfer.done())];
        transfer.streams.clear();
        transfer.speed = 0.0;
        transfer.state = match outcome {
            Some(Ok(saved_name)) => {
                transfer.name = saved_name;
                TransferState::Completed
            }
            Some(Err(reason)) => {
                transfer.error = Some(reason);
                TransferState::Failed
            }
            None if stopping => TransferState::Cancelled,
            None => TransferState::Interrupted,
        };
    }

    fn close(&self, transfer_id: u64, stream_id: u64) {
        let mut inner = self.lock();
        let stopping = inner.stopping;
        let Some(transfer) = inner.transfers.iter_mut().find(|t| t.id == transfer_id) else { return };
        let Some(index) = transfer.streams.iter().position(|s| s.id == stream_id) else { return };

        let stream = transfer.streams.swap_remove(index);
        transfer.sent.push((stream.start, stream.position.load(Ordering::Relaxed)));
        transfer.sent = merge(std::mem::take(&mut transfer.sent));

        if transfer.state != TransferState::Active {
            return;
        }
        let sent: u64 = transfer.sent.iter().map(|(start, end)| end - start).sum();
        if sent == transfer.size {
            transfer.state = TransferState::Completed;
        } else if stopping {
            transfer.state = TransferState::Cancelled;
        } else if transfer.streams.is_empty() {
            transfer.state = TransferState::Interrupted;
        }
        if transfer.state != TransferState::Active {
            transfer.speed = 0.0;
        }
    }

    /// Updates speeds and returns the progress if it changed since the last call.
    /// Calling this on a timer is what throttles UI updates.
    pub fn tick(&self, elapsed: Duration) -> Option<Progress> {
        let mut inner = self.lock();
        for transfer in inner.transfers.iter_mut().filter(|t| t.state == TransferState::Active) {
            let done = transfer.done();
            let sample = done.saturating_sub(transfer.last_done) as f64 / elapsed.as_secs_f64().max(0.001);
            transfer.last_done = done;
            transfer.speed = if transfer.speed == 0.0 {
                sample
            } else {
                transfer.speed + SPEED_SMOOTHING * (sample - transfer.speed)
            };
            if transfer.speed < 1.0 {
                transfer.speed = 0.0;
            }
        }
        let progress = inner.progress();
        (progress != inner.last_reported).then(|| {
            inner.last_reported = progress.clone();
            progress
        })
    }

    /// From now on, streams that end early count as cancelled rather than interrupted.
    pub fn begin_stopping(&self) {
        self.lock().stopping = true;
    }

    pub fn progress(&self) -> Progress {
        self.lock().progress()
    }
}

/// Owned by a response body; dropping it, for whatever reason, ends the stream's bookkeeping.
pub(crate) struct StreamGuard {
    transfers: Transfers,
    transfer_id: u64,
    stream_id: u64,
    position: Arc<AtomicU64>,
}

impl StreamGuard {
    pub fn advance(&self, bytes: u64) {
        self.position.fetch_add(bytes, Ordering::Relaxed);
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.transfers.close(self.transfer_id, self.stream_id);
    }
}

/// Tracks an upload. Dropping it without an outcome means the phone went away or sharing stopped.
pub(crate) struct UploadGuard {
    transfers: Transfers,
    id: u64,
    position: Arc<AtomicU64>,
    outcome: Option<Result<String, &'static str>>,
}

impl UploadGuard {
    pub fn advance(&self, bytes: u64) {
        self.position.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn saved(mut self, name: String) {
        self.outcome = Some(Ok(name));
    }

    pub fn failed(mut self, reason: &'static str) {
        self.outcome = Some(Err(reason));
    }
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        self.transfers.close_upload(self.id, self.outcome.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const PHONE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50));

    fn file() -> SharedFile {
        SharedFile { id: "id".into(), name: "a.bin".into(), size: 100 }
    }

    #[track_caller]
    fn check(transfers: &Transfers, expected: &[(u64, TransferState)]) {
        let actual: Vec<_> = transfers.progress().transfers.iter().map(|t| (t.done, t.state)).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn resumed_download_is_one_transfer() {
        let transfers = Transfers::default();
        let first = transfers.open(&file(), 100, PHONE, 0);
        first.advance(40);
        check(&transfers, &[(40, TransferState::Active)]);
        drop(first);
        check(&transfers, &[(40, TransferState::Interrupted)]);

        let resumed = transfers.open(&file(), 100, PHONE, 30);
        resumed.advance(70);
        drop(resumed);
        check(&transfers, &[(100, TransferState::Completed)]);

        // Downloading it again is a new transfer.
        let _again = transfers.open(&file(), 100, PHONE, 0);
        check(&transfers, &[(100, TransferState::Completed), (0, TransferState::Active)]);
    }

    #[test]
    fn parallel_ranges_do_not_double_count() {
        let transfers = Transfers::default();
        let a = transfers.open(&file(), 100, PHONE, 0);
        let b = transfers.open(&file(), 100, PHONE, 50);
        a.advance(60);
        b.advance(50);
        check(&transfers, &[(100, TransferState::Active)]);
        drop(a);
        check(&transfers, &[(100, TransferState::Active)]);
        drop(b);
        check(&transfers, &[(100, TransferState::Completed)]);
    }

    #[test]
    fn restarting_an_interrupted_download_resets_progress() {
        let transfers = Transfers::default();
        let first = transfers.open(&file(), 100, PHONE, 0);
        first.advance(40);
        drop(first);
        let _second = transfers.open(&file(), 100, PHONE, 0);
        check(&transfers, &[(0, TransferState::Active)]);
    }

    #[test]
    fn stopping_cancels_active_transfers() {
        let transfers = Transfers::default();
        let stream = transfers.open(&file(), 100, PHONE, 0);
        stream.advance(10);
        transfers.begin_stopping();
        drop(stream);
        check(&transfers, &[(10, TransferState::Cancelled)]);
    }

    #[test]
    fn uploads_complete_only_once_saved() {
        let transfers = Transfers::default();
        let saved = transfers.open_upload("a.bin", 100, PHONE);
        saved.advance(100);
        check(&transfers, &[(100, TransferState::Active)]);
        saved.saved("a (1).bin".into());
        transfers.open_upload("a.bin", 100, PHONE).failed("disk full");
        drop(transfers.open_upload("a.bin", 100, PHONE));
        transfers.begin_stopping();
        drop(transfers.open_upload("a.bin", 100, PHONE));
        check(
            &transfers,
            &[
                (100, TransferState::Completed),
                (0, TransferState::Failed),
                (0, TransferState::Interrupted),
                (0, TransferState::Cancelled),
            ],
        );
        let views = transfers.progress().transfers;
        assert_eq!((views[0].name.as_str(), views[1].error), ("a (1).bin", Some("disk full")));
        assert!(views.iter().all(|t| t.direction == Direction::ToLaptop));
    }

    #[test]
    fn empty_files_complete() {
        let transfers = Transfers::default();
        drop(transfers.open(&file(), 0, PHONE, 0));
        check(&transfers, &[(0, TransferState::Completed)]);
    }

    #[test]
    fn tick_measures_speed_and_reports_only_changes() {
        let transfers = Transfers::default();
        assert_eq!(transfers.tick(Duration::from_secs(1)), None);
        let stream = transfers.open(&file(), 100, PHONE, 0);
        stream.advance(50);
        let progress = transfers.tick(Duration::from_millis(500)).unwrap();
        assert_eq!(progress.transfers[0].bytes_per_second, 100);
        drop(stream);
        assert_eq!(transfers.tick(Duration::from_secs(1)).unwrap().transfers[0].bytes_per_second, 0);
        assert_eq!(transfers.tick(Duration::from_secs(1)), None);
    }
}
