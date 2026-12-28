//! One local duplex conversation. Audio adapters own capture and physical playback.
//! Workers are scoped to this session and never inherit device access from it.

pub mod live;

use std::collections::HashMap;
use tokio::{
    sync::mpsc,
    task::{AbortHandle, Id, JoinError, JoinSet},
};

/// PCM frames use the sample rate agreed by the two adapters.
pub enum Input {
    Audio(Vec<i16>),
    /// The host must also flush any audio already handed to its playback device.
    SpeechStarted,
}

pub enum Event<T> {
    Input(Input),
    Play(Vec<i16>),
    Completed {
        id: Id,
        result: Result<T, JoinError>,
    },
}

pub struct Session<T> {
    microphone: mpsc::Receiver<Input>,
    pending: Option<Input>,
    playback: Option<mpsc::Receiver<Vec<i16>>>,
    jobs: JoinSet<T>,
    active: HashMap<Id, AbortHandle>,
}

impl<T: Send + 'static> Session<T> {
    pub fn new(microphone: mpsc::Receiver<Input>) -> Self {
        Self {
            microphone,
            pending: None,
            playback: None,
            jobs: JoinSet::new(),
            active: HashMap::new(),
        }
    }

    /// Keep the sender with its originating response. Replacement or interruption
    /// drops the old queue and wakes any blocked producer with a send error.
    pub fn start_response(&mut self) -> mpsc::Sender<Vec<i16>> {
        let (tx, rx) = mpsc::channel(4);
        self.playback = Some(rx);
        tx
    }

    pub fn delegate(&mut self, work: impl Future<Output = T> + Send + 'static) -> Id {
        let handle = self.jobs.spawn(work);
        let id = handle.id();
        self.active.insert(id, handle);
        id
    }

    /// Suppress delivery even if the worker has finished but hasn't been polled.
    pub fn cancel(&mut self, id: Id) -> bool {
        let Some(handle) = self.active.remove(&id) else {
            return false;
        };
        handle.abort();
        true
    }

    /// Closing the input stream ends the session. Dropping the session also
    /// aborts its workers via JoinSet.
    pub async fn next(&mut self) -> Option<Event<T>> {
        // After servicing one competing event, deliver the held input first.
        if let Some(input) = self.pending.take() {
            return Some(Event::Input(input));
        }
        loop {
            tokio::select! {
                // A queued interruption must beat a buffered playback frame.
                biased;
                input = self.microphone.recv(), if self.pending.is_none() => {
                    let Some(input) = input else {
                        self.playback = None;
                        self.active.clear();
                        self.jobs.shutdown().await;
                        return None;
                    };
                    if matches!(input, Input::SpeechStarted) {
                        self.playback = None;
                        return Some(Event::Input(input));
                    }
                    self.pending = Some(input);
                }
                Some(job) = self.jobs.join_next_with_id(), if !self.jobs.is_empty() => {
                    let (id, result) = match job {
                        Ok((id, output)) => (id, Ok(output)),
                        Err(error) => (error.id(), Err(error)),
                    };
                    if self.active.remove(&id).is_some() {
                        return Some(Event::Completed { id, result });
                    }
                }
                frame = async { self.playback.as_mut().unwrap().recv().await }, if self.playback.is_some() => {
                    if let Some(frame) = frame {
                        return Some(Event::Play(frame));
                    }
                    self.playback = None;
                }
                _ = std::future::ready(()), if self.pending.is_some() => {
                    return self.pending.take().map(Event::Input);
                }
            }
        }
    }
}
