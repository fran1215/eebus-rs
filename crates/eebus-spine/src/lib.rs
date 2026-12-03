//! Sans-IO implementation of SPINE (EEBUS SPINE TS Protocol Specification 1.3.0).
//!
//! SPINE describes a device as entities with features (SPINE TS 3), each feature
//! offering functions such as `measurementListData`, and defines how devices read,
//! write, notify and call those functions with datagrams (chapter 5). The data types
//! come from [`eebus_spine_model`], generated from the SPINE XSDs.
//!
//! - [`LocalDevice`] is this device: its entities, features, functions and their data,
//!   always including the primary `NodeManagement` (entity 0, feature 0).
//! - [`Spine`] is the protocol engine for that device and any number of connected
//!   remote devices. It performs no I/O: the caller feeds it received datagrams, the
//!   current time and application commands, and carries out its [`Output`]s (datagrams
//!   to send, [`Event`]s).
//! - [`RemoteDevice`] is what the engine learned about a remote device through its
//!   detailed discovery.
//!
//! The engine implements the message counters, classifiers and acknowledgements
//! (SPINE TS 5.2), the detailed and use case discovery with runtime changes (7.1, 7.5),
//! subscriptions with notifications (7.4), bindings (7.3) and the destination list of
//! a simple device (7.2). The data that remote server features send in replies and
//! notifications is kept per feature ([`RemoteFeature::data`]), with restricted
//! exchanges (`partial` and `delete` filters, SPINE TS 5.3.4) applied; [`restricted`]
//! does the same for any function data. Writes to local functions need the
//! application's approval ([`Event::WriteRequest`]), because use cases define which
//! values are acceptable; [`Spine::write_restricted`] sends changes only. Partial reads
//! are answered with the full function, as SPINE TS 7.1.1.5.5 permits. Forwarding for
//! other devices (enhanced communication mode, 6.2) is not implemented.
//!
//! # Example
//!
//! ```
//! use std::time::Instant;
//!
//! use eebus_spine::model::{DeviceTypeType, EntityTypeType, FeatureTypeType, FunctionType, RoleType};
//! use eebus_spine::{LocalDevice, LocalEntity, LocalFeature, Operations, Output, Spine, SpineConfig};
//!
//! let mut device = LocalDevice::new("d:_n:EXAMPLE_1", Some(DeviceTypeType::Generic));
//! let measurement = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server)
//!     .with_function(FunctionType::MeasurementListData, Operations::READ);
//! device.add_entity(vec![1], LocalEntity::new(EntityTypeType::Generic).with_feature(1, measurement))?;
//!
//! let mut spine = Spine::new(device, SpineConfig::default());
//! // A transport connected a remote device: the engine starts the detailed discovery.
//! let remote = spine.connected(Instant::now());
//! while let Some(output) = spine.poll_output() {
//!     if let Output::Send { datagram, .. } = output {
//!         // Encode with eebus_json and send it, e.g. as SHIP data with protocolId ee1.0.
//!         assert_eq!(datagram.header.msg_counter, Some(1));
//!     }
//! }
//! # let _ = remote;
//! # Ok::<(), eebus_spine::DeviceError>(())
//! ```
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

extern crate alloc;

mod address;
mod device;
mod function;
mod remote;
pub mod restricted;
mod result;
mod spine;
mod time;

pub use address::{
    FeatureAddress, IncompleteAddress, NODE_MANAGEMENT_ENTITY, NODE_MANAGEMENT_FEATURE,
};
pub use device::{
    BindingPolicy, DeviceError, LocalDevice, LocalEntity, LocalFeature, LocalFunction,
};
pub use eebus_spine_model as model;
pub use function::{Access, Operations, empty_function, function_of};
pub use remote::{RemoteDevice, RemoteEntity, RemoteFeature};
pub use result::ErrorNumber;
pub use spine::{Event, Output, Relation, RemoteId, Request, RequestError, Spine, SpineConfig};
pub use time::{format_date_time, format_duration, parse_date_time, parse_duration};

/// The SPINE specification version this implementation follows.
pub const SPECIFICATION_VERSION: &str = "1.3.0";
