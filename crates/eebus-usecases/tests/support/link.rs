//! Two SPINE engines with use cases, connected through EEBUS JSON, on a simulated
//! clock.

use core::time::Duration;
use std::time::Instant;

use eebus_spine::model::{Datagram, DatagramType};
use eebus_spine::{Event, LocalDevice, Output, RemoteId, Spine, SpineConfig};
use eebus_usecases::UseCase;

pub(crate) struct Side<U: UseCase> {
    pub(crate) spine: Spine,
    pub(crate) use_cases: U,
    /// The other side's id in this engine.
    pub(crate) peer: RemoteId,
    pub(crate) events: Vec<U::Event>,
    pub(crate) spine_events: Vec<Event>,
    /// Whether datagrams from this side reach the other one.
    pub(crate) sending: bool,
}

impl<U: UseCase> Side<U> {
    pub(crate) fn take_events(&mut self) -> Vec<U::Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn take_spine_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.spine_events)
    }

    /// Runs `job` on the engine and the use cases.
    pub(crate) fn with<R>(&mut self, job: impl FnOnce(&mut Spine, &mut U) -> R) -> R {
        job(&mut self.spine, &mut self.use_cases)
    }

    /// Processes the engine's outputs: events go to the use cases, datagrams are
    /// returned.
    fn pump(&mut self, now: Instant) -> Vec<DatagramType> {
        let mut sent = Vec::new();
        while let Some(output) = self.spine.poll_output() {
            match output {
                Output::Send { datagram, .. } => sent.push(*datagram),
                Output::Event(event) => {
                    let _ = self.use_cases.handle_event(&mut self.spine, &event, now);
                    self.spine_events.push(event);
                }
            }
        }
        while let Some(event) = self.use_cases.poll_event() {
            self.events.push(event);
        }
        sent
    }

    fn deadline(&self) -> Option<Instant> {
        [self.spine.poll_timeout(), self.use_cases.poll_timeout()]
            .into_iter()
            .flatten()
            .min()
    }

    fn timeout(&mut self, now: Instant) {
        self.spine.handle_timeout(now);
        self.use_cases.handle_timeout(&mut self.spine, now);
    }
}

fn side<U: UseCase>((device, mut use_cases): (LocalDevice, U), now: Instant) -> Side<U> {
    let mut spine = Spine::new(device, SpineConfig::default());
    use_cases.start(&mut spine, now);
    let peer = spine.connected(now);
    Side {
        spine,
        use_cases,
        peer,
        events: Vec::new(),
        spine_events: Vec::new(),
        sending: true,
    }
}

fn transfer(datagram: &DatagramType) -> DatagramType {
    let json = eebus_json::to_string(&Datagram {
        datagram: datagram.clone(),
    })
    .expect("datagrams encode");
    eebus_json::from_str::<Datagram>(&json)
        .expect("datagrams decode")
        .datagram
}

pub(crate) struct Link<A: UseCase, B: UseCase> {
    pub(crate) now: Instant,
    pub(crate) a: Side<A>,
    pub(crate) b: Side<B>,
}

impl<A: UseCase, B: UseCase> Link<A, B> {
    /// Starts both devices with their use cases and connects them.
    pub(crate) fn new(a: (LocalDevice, A), b: (LocalDevice, B)) -> Self {
        let now = Instant::now();
        let mut link = Self {
            now,
            a: side(a, now),
            b: side(b, now),
        };
        link.run();
        link
    }

    /// Delivers messages until both sides are idle.
    #[expect(clippy::panic, reason = "an endless conversation fails the test")]
    pub(crate) fn run(&mut self) {
        for _ in 0..1_000 {
            let from_a = self.a.pump(self.now);
            let from_b = self.b.pump(self.now);
            if from_a.is_empty() && from_b.is_empty() {
                return;
            }
            if self.a.sending {
                for datagram in &from_a {
                    self.b
                        .spine
                        .handle_datagram(self.b.peer, transfer(datagram), self.now);
                }
            }
            if self.b.sending {
                for datagram in &from_b {
                    self.a
                        .spine
                        .handle_datagram(self.a.peer, transfer(datagram), self.now);
                }
            }
        }
        panic!("the devices do not stop talking");
    }

    /// Lets `duration` pass, firing timers and delivering messages on the way.
    pub(crate) fn advance(&mut self, duration: Duration) {
        let end = self.now + duration;
        loop {
            let next = [self.a.deadline(), self.b.deadline()]
                .into_iter()
                .flatten()
                .filter(|deadline| *deadline <= end)
                .min();
            let Some(next) = next else {
                break;
            };
            self.now = self.now.max(next);
            self.a.timeout(self.now);
            self.b.timeout(self.now);
            self.run();
        }
        self.now = end;
        self.a.timeout(self.now);
        self.b.timeout(self.now);
        self.run();
    }
}
