//! Heartbeats of a `DeviceDiagnosis` server (`deviceDiagnosisHeartbeatData`), which
//! use cases such as LPC use to detect a lost partner.

use core::time::Duration;
use std::time::{Instant, SystemTime};

use eebus_spine::model::{DataChoiceGroup, DeviceDiagnosisHeartbeatDataType, FunctionType};
use eebus_spine::{
    FeatureAddress, LocalDevice, Operations, Spine, format_date_time, format_duration,
};

use crate::common::{add_function, set_local_data};

/// Sends the heartbeat of a local `DeviceDiagnosis` server: its subscribers get a
/// notification every interval.
#[derive(Debug)]
pub(crate) struct Heartbeat {
    feature: FeatureAddress,
    interval: Duration,
    counter: u64,
    next: Option<Instant>,
}

impl Heartbeat {
    /// Adds the heartbeat function to the `DeviceDiagnosis` server `feature`, unless
    /// another use case on the entity already did: that one sends the heartbeat.
    pub(crate) fn install(
        device: &mut LocalDevice,
        feature: &FeatureAddress,
        interval: Duration,
    ) -> Option<Self> {
        let function = FunctionType::DeviceDiagnosisHeartbeatData;
        let present = device
            .feature(feature)
            .is_some_and(|local| local.functions.contains_key(&function));
        if present {
            return None;
        }
        add_function(device, feature, function, Operations::READ);
        let heartbeat = Self {
            feature: feature.clone(),
            interval,
            counter: 0,
            next: None,
        };
        set_local_data(device, feature, heartbeat.data());
        Some(heartbeat)
    }

    fn data(&self) -> DataChoiceGroup {
        DataChoiceGroup::DeviceDiagnosisHeartbeatData(DeviceDiagnosisHeartbeatDataType {
            timestamp: Some(format_date_time(SystemTime::now())),
            heartbeat_counter: Some(self.counter),
            // Receivers consider the heartbeat missing after two intervals.
            heartbeat_timeout: Some(format_duration(self.interval.saturating_mul(2))),
        })
    }

    pub(crate) fn start(&mut self, spine: &mut Spine, now: Instant) {
        self.beat(spine, now);
    }

    pub(crate) fn handle_timeout(&mut self, spine: &mut Spine, now: Instant) {
        if self.next.is_some_and(|next| next <= now) {
            self.beat(spine, now);
        }
    }

    pub(crate) const fn poll_timeout(&self) -> Option<Instant> {
        self.next
    }

    fn beat(&mut self, spine: &mut Spine, now: Instant) {
        self.counter = self.counter.wrapping_add(1);
        // The feature and function were added at setup.
        drop(spine.set_data(&self.feature, self.data()));
        self.next = Some(now + self.interval);
    }
}
