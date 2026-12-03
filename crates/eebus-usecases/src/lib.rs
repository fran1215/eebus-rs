//! Sans-IO EEBUS use cases on top of the [`eebus_spine::Spine`] engine.
//!
//! A use case specification says which features, functions and data two devices use
//! for one purpose, and how they behave. Each module here implements the actors of
//! one use case:
//!
//! - [`lpc`]: Limitation of Power Consumption 1.0.0, both the Energy Guard
//!   ([`lpc::EgLpc`], e.g. a grid operator's control box) and the Controllable System
//!   ([`lpc::CsLpc`], e.g. a heat pump or an energy manager) with its state machine
//!   and failsafe behaviour.
//! - [`mpc`]: Monitoring of Power Consumption 1.0.0, both the Monitoring Appliance
//!   ([`mpc::MaMpc`]) and the Monitored Unit ([`mpc::MuMpc`]).
//!
//! # How a use case runs
//!
//! An actor is created against the [`LocalDevice`](eebus_spine::LocalDevice) before
//! the engine starts: it adds the features and functions it needs to an entity and
//! announces the use case (SPINE TS 7.5). Several actors can share an entity and
//! its features. Then every actor implements [`UseCase`], which its driver calls:
//!
//! 1. [`UseCase::start`] once, when the engine runs.
//! 2. [`UseCase::handle_event`] with every [`eebus_spine::Event`] of the engine.
//!    Actors find their partners through the remote use cases, subscribe, bind and
//!    read, and answer the writes to their own data.
//! 3. [`UseCase::handle_timeout`] at [`UseCase::poll_timeout`], for heartbeats and
//!    the timers of the use case.
//! 4. [`UseCase::poll_event`] for what the application should know about.
//!
//! The application calls the actors' methods with the engine, e.g.
//! [`lpc::EgLpc::write_limit`]. Data received from partners stays in the engine
//! ([`eebus_spine::RemoteFeature::data`]); the actors' getters read it from there.
//! `eebus-tokio` runs all of this for a tuple of actors.
//!
//! # Example
//!
//! ```
//! use std::time::Instant;
//!
//! use eebus_spine::model::{DeviceTypeType, EntityTypeType};
//! use eebus_spine::{LocalDevice, LocalEntity, Output, Spine, SpineConfig};
//! use eebus_usecases::UseCase as _;
//! use eebus_usecases::lpc::{CsLpc, CsLpcConfig};
//! use eebus_usecases::mpc::{Measurand, MuMpc, MuMpcConfig, Phases};
//!
//! let mut device = LocalDevice::new("d:_n:EXAMPLE_HP", Some(DeviceTypeType::HeatGenerationSystem));
//! device.add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))?;
//! let lpc = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0))?;
//! let mpc = MuMpc::new(&mut device, &[1], MuMpcConfig::new(Phases::Abc).with(Measurand::EnergyConsumed))?;
//! let mut use_cases = (lpc, mpc);
//!
//! let now = Instant::now();
//! let mut spine = Spine::new(device, SpineConfig::default());
//! use_cases.start(&mut spine, now);
//! // For each output of the engine: send datagrams, and pass events to the use cases.
//! while let Some(output) = spine.poll_output() {
//!     if let Output::Event(event) = output {
//!         let _ = use_cases.handle_event(&mut spine, &event, now);
//!     }
//! }
//! // Until an Energy Guard takes control, the failsafe limit applies.
//! assert_eq!(use_cases.0.power_limit(), Some(4_200.0));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

extern crate alloc;

mod common;
mod heartbeat;
pub mod lpc;
pub mod mpc;

use core::convert::Infallible;
use core::ops::ControlFlow;
use std::time::Instant;

pub use common::{RemoteEntityId, SetupError, number_value, scaled_number};
use eebus_spine::Spine;

/// An actor of a use case, driven with the events and timers of a [`Spine`] engine;
/// see the [crate documentation](crate).
///
/// Tuples of use cases with the same event type are use cases too, so a device with
/// several actors is driven as one.
pub trait UseCase {
    /// What the use case reports to the application.
    type Event;

    /// Starts the use case once the engine runs, e.g. its heartbeat.
    fn start(&mut self, spine: &mut Spine, now: Instant);

    /// Handles an event of the engine. Returns [`ControlFlow::Break`] when the use
    /// case answered a request ([`eebus_spine::Event::WriteRequest`] or
    /// [`eebus_spine::Event::Call`]) that nothing else may answer.
    fn handle_event(
        &mut self,
        spine: &mut Spine,
        event: &eebus_spine::Event,
        now: Instant,
    ) -> ControlFlow<()>;

    /// Processes expired timers.
    fn handle_timeout(&mut self, spine: &mut Spine, now: Instant);

    /// When [`UseCase::handle_timeout`] must be called next, if at all.
    fn poll_timeout(&self) -> Option<Instant>;

    /// The next event for the application.
    fn poll_event(&mut self) -> Option<Self::Event>;
}

/// No use cases: the application works with the engine alone.
impl UseCase for () {
    type Event = Infallible;

    fn start(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn handle_event(
        &mut self,
        _spine: &mut Spine,
        _event: &eebus_spine::Event,
        _now: Instant,
    ) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }

    fn handle_timeout(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn poll_timeout(&self) -> Option<Instant> {
        None
    }

    fn poll_event(&mut self) -> Option<Infallible> {
        None
    }
}

/// Implements [`UseCase`] for a tuple whose members share the event type.
macro_rules! tuple_use_case {
    ($first:ident : $first_index:tt $(, $name:ident : $index:tt)*) => {
        impl<$first: UseCase, $($name: UseCase<Event = $first::Event>),*> UseCase
            for ($first, $($name),*)
        {
            type Event = $first::Event;

            fn start(&mut self, spine: &mut Spine, now: Instant) {
                self.$first_index.start(spine, now);
                $(self.$index.start(spine, now);)*
            }

            fn handle_event(
                &mut self,
                spine: &mut Spine,
                event: &eebus_spine::Event,
                now: Instant,
            ) -> ControlFlow<()> {
                self.$first_index.handle_event(spine, event, now)?;
                $(self.$index.handle_event(spine, event, now)?;)*
                ControlFlow::Continue(())
            }

            fn handle_timeout(&mut self, spine: &mut Spine, now: Instant) {
                self.$first_index.handle_timeout(spine, now);
                $(self.$index.handle_timeout(spine, now);)*
            }

            fn poll_timeout(&self) -> Option<Instant> {
                [self.$first_index.poll_timeout() $(, self.$index.poll_timeout())*]
                    .into_iter()
                    .flatten()
                    .min()
            }

            fn poll_event(&mut self) -> Option<Self::Event> {
                self.$first_index.poll_event()
                    $(.or_else(|| self.$index.poll_event()))*
            }
        }
    };
}

tuple_use_case!(A: 0);
tuple_use_case!(A: 0, B: 1);
tuple_use_case!(A: 0, B: 1, C: 2);
tuple_use_case!(A: 0, B: 1, C: 2, D: 3);
tuple_use_case!(A: 0, B: 1, C: 2, D: 3, E: 4);
tuple_use_case!(A: 0, B: 1, C: 2, D: 3, E: 4, F: 5);
tuple_use_case!(A: 0, B: 1, C: 2, D: 3, E: 4, F: 5, G: 6);
tuple_use_case!(A: 0, B: 1, C: 2, D: 3, E: 4, F: 5, G: 6, H: 7);

/// An event of one of the use cases of this crate.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum UseCaseEvent {
    /// Limitation of Power Consumption, Energy Guard.
    EgLpc(lpc::EgEvent),
    /// Limitation of Power Consumption, Controllable System.
    CsLpc(lpc::CsEvent),
    /// Monitoring of Power Consumption, Monitoring Appliance.
    MaMpc(mpc::MaEvent),
}
