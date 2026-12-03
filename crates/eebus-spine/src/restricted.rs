//! Restricted function exchange: `partial` and `delete` filters (SPINE TS 5.3.4).
//!
//! A write or notify can change parts of a function instead of replacing it: a
//! `delete` filter removes list entries (chosen by selectors) or elements of them, and
//! a `partial` filter merges the transmitted entries into the existing ones. List
//! entries are matched by their identifier elements, e.g. `limitId` for
//! `loadControlLimitData`. [`apply_filters`] computes the resulting full function,
//! for any function type.

use eebus_spine_model::{
    CmdControlType, DataChoiceGroup, DataElementsChoiceGroup, DataSelectorsChoiceGroup,
    ElementTagType, FilterType, FunctionType,
};
use serde::Serialize;
use serde_json::{Map, Value};

/// Identifier elements of list entries, by entry element (SPINE resource
/// specification; the same identifiers spine-go uses).
const KEYS: &[(&str, &[&str])] = &[
    ("alarmData", &["alarmId"]),
    ("billConstraintsData", &["billId"]),
    ("billData", &["billId"]),
    ("billDescriptionData", &["billId"]),
    ("bindingManagementEntryData", &["bindingId"]),
    ("commodityData", &["commodityId"]),
    ("deviceConfigurationKeyValueConstraintsData", &["keyId"]),
    ("deviceConfigurationKeyValueData", &["keyId"]),
    ("deviceConfigurationKeyValueDescriptionData", &["keyId"]),
    (
        "electricalConnectionCharacteristicData",
        &["electricalConnectionId", "parameterId", "characteristicId"],
    ),
    (
        "electricalConnectionDescriptionData",
        &["electricalConnectionId"],
    ),
    (
        "electricalConnectionParameterDescriptionData",
        &["electricalConnectionId", "parameterId"],
    ),
    (
        "electricalConnectionPermittedValueSetData",
        &["electricalConnectionId", "parameterId"],
    ),
    ("electricalConnectionStateData", &["electricalConnectionId"]),
    ("hvacOperationModeDescriptionData", &["operationModeId"]),
    ("hvacOverrunData", &["overrunId"]),
    ("hvacOverrunDescriptionData", &["overrunId"]),
    ("hvacSystemFunctionData", &["systemFunctionId"]),
    ("hvacSystemFunctionDescriptionData", &["systemFunctionId"]),
    (
        "hvacSystemFunctionOperationModeRelationData",
        &["systemFunctionId"],
    ),
    (
        "hvacSystemFunctionPowerSequenceRelationData",
        &["systemFunctionId"],
    ),
    (
        "hvacSystemFunctionSetpointRelationData",
        &["systemFunctionId"],
    ),
    ("identificationData", &["identificationId"]),
    ("incentiveData", &["incentiveId"]),
    ("incentiveDescriptionData", &["incentiveId"]),
    ("loadControlEventData", &["eventId"]),
    ("loadControlLimitConstraintsData", &["limitId"]),
    ("loadControlLimitData", &["limitId"]),
    ("loadControlLimitDescriptionData", &["limitId"]),
    ("loadControlStateData", &["eventId"]),
    ("measurementConstraintsData", &["measurementId"]),
    ("measurementData", &["measurementId", "valueType"]),
    ("measurementDescriptionData", &["measurementId"]),
    ("measurementSeriesData", &["measurementId", "valueType"]),
    ("measurementThresholdRelationData", &["measurementId"]),
    ("messagingData", &["messagingNumber"]),
    ("networkManagementDeviceDescriptionData", &["deviceAddress"]),
    ("networkManagementEntityDescriptionData", &["entityAddress"]),
    (
        "networkManagementFeatureDescriptionData",
        &["featureAddress"],
    ),
    ("operatingConstraintsDurationData", &["sequenceId"]),
    ("operatingConstraintsInterruptData", &["sequenceId"]),
    ("operatingConstraintsPowerDescriptionData", &["sequenceId"]),
    ("operatingConstraintsPowerLevelData", &["sequenceId"]),
    ("operatingConstraintsPowerRangeData", &["sequenceId"]),
    ("operatingConstraintsResumeImplicationData", &["sequenceId"]),
    ("powerSequenceAlternativesRelationData", &["alternativesId"]),
    ("powerSequenceDescriptionData", &["sequenceId"]),
    ("powerSequencePriceData", &["sequenceId"]),
    ("powerSequenceScheduleConstraintsData", &["sequenceId"]),
    ("powerSequenceScheduleData", &["sequenceId"]),
    ("powerSequenceSchedulePreferenceData", &["sequenceId"]),
    ("powerSequenceStateData", &["sequenceId"]),
    ("powerTimeSlotScheduleConstraintsData", &["sequenceId"]),
    ("powerTimeSlotScheduleData", &["sequenceId"]),
    ("powerTimeSlotValueData", &["sequenceId"]),
    ("sessionIdentificationData", &["sessionId"]),
    ("sessionMeasurementRelationData", &["sessionId"]),
    ("setpointConstraintsData", &["setpointId"]),
    ("setpointData", &["setpointId"]),
    ("setpointDescriptionData", &["setpointId"]),
    ("stateInformationData", &["stateInformationId"]),
    ("subscriptionManagementEntryData", &["subscriptionId"]),
    ("supplyConditionData", &["conditionId"]),
    ("supplyConditionDescriptionData", &["conditionId"]),
    ("supplyConditionThresholdRelationData", &["conditionId"]),
    ("tariffBoundaryRelationData", &["tariffId"]),
    ("tariffData", &["tariffId"]),
    ("tariffDescriptionData", &["tariffId"]),
    ("tariffTierRelationData", &["tariffId"]),
    ("taskManagementJobData", &["jobId"]),
    ("taskManagementJobDescriptionData", &["jobId"]),
    ("taskManagementJobRelationData", &["jobId"]),
    ("thresholdConstraintsData", &["thresholdId"]),
    ("thresholdData", &["thresholdId"]),
    ("thresholdDescriptionData", &["thresholdId"]),
    ("tierBoundaryData", &["boundaryId"]),
    ("tierBoundaryDescriptionData", &["boundaryId"]),
    ("tierData", &["tierId"]),
    ("tierDescriptionData", &["tierId"]),
    ("tierIncentiveRelationData", &["tierId"]),
    ("timeSeriesConstraintsData", &["timeSeriesId"]),
    ("timeSeriesData", &["timeSeriesId"]),
    ("timeSeriesDescriptionData", &["timeSeriesId"]),
    ("timeTableConstraintsData", &["timeTableId"]),
    ("timeTableData", &["timeTableId"]),
    ("timeTableDescriptionData", &["timeTableId"]),
];

/// Error applying a restricted function exchange.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RestrictedError {
    /// The data is of another function than the one changed.
    #[error("the data is not of the function {0:?}")]
    WrongFunction(FunctionType),
    /// The data does not have the shape of its function.
    #[error("the function data cannot be converted")]
    Convert(#[from] serde_json::Error),
}

/// A `partial` filter without selectors: the transmitted entries are merged into
/// the existing ones by their identifiers.
#[must_use]
pub fn partial_filter() -> FilterType {
    FilterType {
        cmd_control: Some(CmdControlType {
            partial: Some(ElementTagType {}),
            delete: None,
        }),
        ..FilterType::default()
    }
}

/// A `delete` filter: removes the entries chosen by `selectors` (all without
/// selectors), or only their `elements` if given.
#[must_use]
pub fn delete_filter(
    selectors: Option<DataSelectorsChoiceGroup>,
    elements: Option<DataElementsChoiceGroup>,
) -> FilterType {
    FilterType {
        cmd_control: Some(CmdControlType {
            delete: Some(ElementTagType {}),
            partial: None,
        }),
        data_selectors: selectors.into_iter().collect(),
        data_elements: elements,
        ..FilterType::default()
    }
}

/// Whether `filters` make an exchange restricted (`partial` or `delete`).
#[must_use]
pub fn is_restricted(filters: &[FilterType]) -> bool {
    filters.iter().any(|filter| filter.cmd_control.is_some())
}

/// The full data of `function` after a write or notify with `filters` and the
/// transmitted `update` (SPINE TS 5.3.4).
///
/// Without `partial` or `delete` filters, `update` replaces `current`. Deletes are
/// applied first, then the `partial` merge: entries of list functions (`...ListData`)
/// with the same identifiers are updated element by element, others are added; with
/// selectors, the first transmitted entry updates every selected entry. Other
/// functions are merged element by element. Selectors match entries whose elements
/// equal the selector's.
///
/// # Errors
///
/// [`RestrictedError::WrongFunction`] if `current` or `update` is of another function,
/// [`RestrictedError::Convert`] if the result does not fit the function.
pub fn apply_filters(
    function: &FunctionType,
    current: Option<&DataChoiceGroup>,
    update: Option<&DataChoiceGroup>,
    filters: &[FilterType],
) -> Result<DataChoiceGroup, RestrictedError> {
    let name = function.as_str();
    for data in current.iter().chain(update.iter()) {
        if data.element_name() != name {
            return Err(RestrictedError::WrongFunction(function.clone()));
        }
    }
    if !is_restricted(filters) {
        if let Some(update) = update {
            return Ok(update.clone());
        }
    }
    let mut body = current.map(body_of).transpose()?.unwrap_or_default();
    let update = update.map(body_of).transpose()?.unwrap_or_default();
    let list = name.ends_with("ListData");
    let mut partial = None;
    for filter in filters {
        let Some(control) = &filter.cmd_control else {
            continue;
        };
        let selectors = filter
            .data_selectors
            .iter()
            .map(choice_body)
            .collect::<Result<Vec<_>, _>>()?;
        if control.delete.is_some() {
            let elements = filter.data_elements.as_ref().map(choice_body).transpose()?;
            delete(&mut body, list, &selectors, elements.as_ref());
        }
        if control.partial.is_some() {
            partial = Some(selectors);
        }
    }
    if let Some(selectors) = partial {
        merge(&mut body, update, list, &selectors);
    }
    let mut document = Map::new();
    document.insert(name.to_owned(), Value::Object(body));
    Ok(serde_json::from_value(Value::Object(document))?)
}

/// The element content of a single-element choice, e.g. the object inside
/// `{"loadControlLimitListData": {...}}`.
fn choice_body<T: Serialize>(choice: &T) -> Result<Map<String, Value>, serde_json::Error> {
    let Value::Object(document) = serde_json::to_value(choice)? else {
        return Ok(Map::new());
    };
    Ok(document
        .into_iter()
        .next()
        .and_then(|(_, value)| match value {
            Value::Object(body) => Some(body),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => None,
        })
        .unwrap_or_default())
}

fn body_of(data: &DataChoiceGroup) -> Result<Map<String, Value>, serde_json::Error> {
    choice_body(data)
}

/// The entries of a list function and their element name.
fn entries(body: &mut Map<String, Value>) -> Option<(&str, &mut Vec<Value>)> {
    body.iter_mut().find_map(|(name, value)| match value {
        Value::Array(entries) => Some((name.as_str(), entries)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => {
            None
        }
    })
}

fn keys(element: &str) -> Option<&'static [&'static str]> {
    KEYS.iter()
        .find(|(name, _)| *name == element)
        .map(|(_, keys)| *keys)
}

fn matches(entry: &Value, selectors: &[Map<String, Value>]) -> bool {
    selectors.iter().all(|selector| {
        selector
            .iter()
            .all(|(element, value)| entry.get(element) == Some(value))
    })
}

fn same_entry(keys: &[&str], a: &Value, b: &Value) -> bool {
    !keys.is_empty() && keys.iter().all(|key| a.get(*key) == b.get(*key))
}

fn delete(
    body: &mut Map<String, Value>,
    list: bool,
    selectors: &[Map<String, Value>],
    elements: Option<&Map<String, Value>>,
) {
    if !list {
        match elements {
            Some(elements) => remove_elements(body, elements, &[]),
            None => body.clear(),
        }
        return;
    }
    let Some((element, entries)) = entries(body) else {
        return;
    };
    let keys = keys(element).unwrap_or_default();
    match elements {
        Some(elements) => {
            for entry in entries.iter_mut().filter(|entry| matches(entry, selectors)) {
                if let Value::Object(entry) = entry {
                    remove_elements(entry, elements, keys);
                }
            }
        }
        None => entries.retain(|entry| !matches(entry, selectors)),
    }
}

/// Removes `elements` (an `...ElementsType` instance) from `target`, keeping the
/// identifiers `keys`.
fn remove_elements(target: &mut Map<String, Value>, elements: &Map<String, Value>, keys: &[&str]) {
    for (name, element) in elements {
        if keys.contains(&name.as_str()) {
            continue;
        }
        match (element, target.get_mut(name)) {
            (Value::Object(nested), Some(Value::Object(child))) if !nested.is_empty() => {
                remove_elements(child, nested, &[]);
            }
            _ => {
                target.remove(name);
            }
        }
    }
}

fn merge(
    body: &mut Map<String, Value>,
    mut update: Map<String, Value>,
    list: bool,
    selectors: &[Map<String, Value>],
) {
    if !list {
        body.extend(update);
        return;
    }
    let Some((element, changes)) = entries(&mut update) else {
        return;
    };
    let element = element.to_owned();
    let changes = core::mem::take(changes);
    let Value::Array(entries) = body
        .entry(element.clone())
        .or_insert_with(|| Value::Array(Vec::new()))
    else {
        return;
    };
    if !selectors.is_empty() {
        if let Some(Value::Object(change)) = changes.into_iter().next() {
            for entry in entries.iter_mut().filter(|entry| matches(entry, selectors)) {
                overlay(entry, &change);
            }
        }
        return;
    }
    let keys = keys(&element).unwrap_or_default();
    for change in changes {
        let Value::Object(fields) = &change else {
            continue;
        };
        match entries
            .iter_mut()
            .find(|entry| same_entry(keys, entry, &change))
        {
            Some(entry) => overlay(entry, fields),
            None => entries.push(change),
        }
    }
}

fn overlay(entry: &mut Value, fields: &Map<String, Value>) {
    if let Value::Object(entry) = entry {
        entry.extend(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
    }
}

#[cfg(test)]
mod tests {
    use eebus_spine_model::{
        LoadControlLimitDataElementsType, LoadControlLimitDataType,
        LoadControlLimitListDataSelectorsType, LoadControlLimitListDataType, ScaledNumberType,
        TimePeriodElementsType, TimePeriodType,
    };

    use super::*;

    fn limit(id: u32, watts: i64, active: bool) -> LoadControlLimitDataType {
        LoadControlLimitDataType {
            limit_id: Some(id),
            is_limit_active: Some(active),
            is_limit_changeable: Some(true),
            value: Some(ScaledNumberType {
                number: Some(watts),
                scale: Some(0),
            }),
            time_period: Some(TimePeriodType {
                end_time: Some("PT2H".to_owned()),
                start_time: None,
            }),
        }
    }

    fn limits(entries: Vec<LoadControlLimitDataType>) -> DataChoiceGroup {
        DataChoiceGroup::LoadControlLimitListData(LoadControlLimitListDataType {
            load_control_limit_data: entries,
        })
    }

    const FUNCTION: FunctionType = FunctionType::LoadControlLimitListData;

    #[test]
    fn full_exchange_replaces() {
        let current = limits(vec![limit(1, 100, true), limit(2, 200, true)]);
        let update = limits(vec![limit(3, 300, false)]);
        let result = apply_filters(&FUNCTION, Some(&current), Some(&update), &[]).unwrap();
        assert_eq!(result, update);
    }

    #[test]
    fn partial_merges_by_identifier() {
        let current = limits(vec![limit(1, 100, true), limit(2, 200, true)]);
        let change = LoadControlLimitDataType {
            limit_id: Some(2),
            is_limit_active: Some(false),
            ..LoadControlLimitDataType::default()
        };
        let update = limits(vec![change, limit(3, 300, true)]);
        let result = apply_filters(
            &FUNCTION,
            Some(&current),
            Some(&update),
            &[partial_filter()],
        )
        .unwrap();
        let mut changed = limit(2, 200, false);
        changed.is_limit_active = Some(false);
        assert_eq!(
            result,
            limits(vec![limit(1, 100, true), changed, limit(3, 300, true)])
        );
    }

    #[test]
    fn delete_then_partial_as_eebus_go_writes_limits() {
        let current = limits(vec![limit(1, 100, true), limit(2, 200, true)]);
        // Delete the time period of limit 1, then set its value without one.
        let filters = [
            delete_filter(
                Some(DataSelectorsChoiceGroup::LoadControlLimitListDataSelectors(
                    LoadControlLimitListDataSelectorsType { limit_id: Some(1) },
                )),
                Some(DataElementsChoiceGroup::LoadControlLimitDataElements(
                    LoadControlLimitDataElementsType {
                        time_period: Some(TimePeriodElementsType::default()),
                        ..LoadControlLimitDataElementsType::default()
                    },
                )),
            ),
            partial_filter(),
        ];
        let update = limits(vec![LoadControlLimitDataType {
            limit_id: Some(1),
            is_limit_active: Some(true),
            value: Some(ScaledNumberType {
                number: Some(4_200),
                scale: Some(0),
            }),
            ..LoadControlLimitDataType::default()
        }]);
        let result = apply_filters(&FUNCTION, Some(&current), Some(&update), &filters).unwrap();
        let mut expected = limit(1, 4_200, true);
        expected.time_period = None;
        assert_eq!(result, limits(vec![expected, limit(2, 200, true)]));
    }

    #[test]
    fn delete_removes_selected_entries() {
        let current = limits(vec![limit(1, 100, true), limit(2, 200, true)]);
        let selected = delete_filter(
            Some(DataSelectorsChoiceGroup::LoadControlLimitListDataSelectors(
                LoadControlLimitListDataSelectorsType { limit_id: Some(2) },
            )),
            None,
        );
        let result = apply_filters(&FUNCTION, Some(&current), None, &[selected]).unwrap();
        assert_eq!(result, limits(vec![limit(1, 100, true)]));
        let all = apply_filters(
            &FUNCTION,
            Some(&current),
            None,
            &[delete_filter(None, None)],
        );
        assert_eq!(all.unwrap(), limits(Vec::new()));
    }

    #[test]
    fn rejects_other_functions() {
        let current = limits(Vec::new());
        let error = apply_filters(
            &FunctionType::MeasurementListData,
            Some(&current),
            None,
            &[partial_filter()],
        );
        assert!(matches!(error, Err(RestrictedError::WrongFunction(_))));
    }
}
