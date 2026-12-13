//! Fakes to test with: a transport that answers what it is told, and a
//! clock that moves when it is told.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use tierswitch_core::application::{Clock, Request, Response, Transport, TransportError};

type Answer = dyn Fn(&Request) -> Result<Response, TransportError> + Send + Sync;

/// A transport that answers each request by a function, and notes every
/// request it is sent.
#[derive(Clone)]
pub struct FakeTransport {
    answer: Arc<Answer>,
    sent: Arc<Mutex<Vec<Request>>>,
}

impl std::fmt::Debug for FakeTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeTransport").finish_non_exhaustive()
    }
}

impl FakeTransport {
    /// Answers each request with `answer`.
    pub fn new(
        answer: impl Fn(&Request) -> Result<Response, TransportError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            answer: Arc::new(answer),
            sent: Arc::default(),
        }
    }

    /// Every request sent so far, in order.
    pub fn sent(&self) -> Vec<Request> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Transport for FakeTransport {
    async fn send(&self, request: Request) -> Result<Response, TransportError> {
        let answer = (self.answer)(&request);
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(request);
        answer
    }
}

/// A clock that only moves when told.
#[derive(Debug, Clone)]
pub struct FakeClock {
    now: Arc<Mutex<Timestamp>>,
}

impl FakeClock {
    /// A clock at `now`.
    pub fn at(now: Timestamp) -> Self {
        Self {
            now: Arc::new(Mutex::new(now)),
        }
    }

    /// Moves it `by` forward.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *now += SignedDuration::try_from(by).unwrap_or(SignedDuration::MAX);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}
