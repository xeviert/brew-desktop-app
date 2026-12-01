//! What the desktop tells `brewd` about each batch it should watch.
//!
//! Built from `brewery.db` on every sync (`db::alert::build_watches`) and pushed whole,
//! so `brewd` never holds a stale half of it: a pitch, a packaging or a changed band
//! reaches the Pi within one poll. Feeds name a journal device and column, never a
//! stream id — `brewd` has no database to look one up in.

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    calc::{
        health::HealthParams,
        stability::{ExpectedFg, StabilityParams},
    },
    config::IspindelUnit,
    units::{Sg, Timestamp},
};

/// The `"v"` a [`WatchSet`] carries. A `brewd` and a desktop that disagree on what a
/// watch means refuse each other rather than judge half of one.
pub const WATCH_VERSION: u64 = 2;

/// One journal column, from the moment it was bound to the batch. Readings before
/// `since` are the vessel's previous batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    pub device: String,
    pub column: String,
    pub since: Timestamp,
}

/// A gravity column and what unit the device reports it in — only the desktop's
/// config knows, and a watch is only built once it does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GravityFeed {
    pub device: String,
    pub column: String,
    pub since: Timestamp,
    pub unit: IspindelUnit,
}

pub const TEMP_RATE_DELTA_C_DEFAULT: f64 = 2.0;
pub const TEMP_RATE_WINDOW_SECS_DEFAULT: i64 = 3 * 3_600;
pub const OVERDUE_GRACE_SECS_DEFAULT: i64 = 12 * 3_600;
/// An Inkbird stepped down 2 °C a day leaves the beer creeping back up most of a degree
/// between steps, so a day can show under half a degree of net progress. A day and a
/// half spans a step.
pub const TEMP_STALL_C_DEFAULT: f64 = 0.5;
pub const TEMP_STALL_WINDOW_SECS_DEFAULT: i64 = 36 * 3_600;
/// That creep tops out near half a degree over 6 h.
pub const TEMP_REVERSE_C_DEFAULT: f64 = 0.8;
pub const TEMP_REVERSE_WINDOW_SECS_DEFAULT: i64 = 6 * 3_600;

/// The alert rules' own thresholds, from `[alerts]` in the desktop's config.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertParams {
    /// [`super::Rule::TempRate`]: more than this change…
    pub temp_rate_delta_c: f64,
    /// …within this long.
    pub temp_rate_window_secs: i64,
    /// [`super::Rule::Overdue`]: this long past due.
    pub overdue_grace_secs: i64,
    // The approach rules, while the beer heads for a new step's band. Defaulted so a
    // set from a desktop that predates them still reads.
    /// Stalled: less progress toward the band than this…
    #[serde(default = "default_temp_stall_c")]
    pub temp_stall_c: f64,
    /// …over this long.
    #[serde(default = "default_temp_stall_window_secs")]
    pub temp_stall_window_secs: i64,
    /// Reversing: this far back the wrong way…
    #[serde(default = "default_temp_reverse_c")]
    pub temp_reverse_c: f64,
    /// …within this long.
    #[serde(default = "default_temp_reverse_window_secs")]
    pub temp_reverse_window_secs: i64,
}

fn default_temp_stall_c() -> f64 {
    TEMP_STALL_C_DEFAULT
}
fn default_temp_stall_window_secs() -> i64 {
    TEMP_STALL_WINDOW_SECS_DEFAULT
}
fn default_temp_reverse_c() -> f64 {
    TEMP_REVERSE_C_DEFAULT
}
fn default_temp_reverse_window_secs() -> i64 {
    TEMP_REVERSE_WINDOW_SECS_DEFAULT
}

impl Default for AlertParams {
    fn default() -> Self {
        Self {
            temp_rate_delta_c: TEMP_RATE_DELTA_C_DEFAULT,
            temp_rate_window_secs: TEMP_RATE_WINDOW_SECS_DEFAULT,
            overdue_grace_secs: OVERDUE_GRACE_SECS_DEFAULT,
            temp_stall_c: TEMP_STALL_C_DEFAULT,
            temp_stall_window_secs: TEMP_STALL_WINDOW_SECS_DEFAULT,
            temp_reverse_c: TEMP_REVERSE_C_DEFAULT,
            temp_reverse_window_secs: TEMP_REVERSE_WINDOW_SECS_DEFAULT,
        }
    }
}

/// The batch's current schedule step, when something says it's done: a minimum time,
/// a gravity, or both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepWatch {
    pub id: i64,
    pub name: String,
    pub started: Timestamp,
    pub min_hours: Option<f64>,
    pub target_sg: Option<Sg>,
}

/// Something due at a set time and not done yet: a day-N reminder, a timed addition the
/// recipe plans and the batch hasn't had.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReminderWatch {
    /// The alert's subject: `reminder:<id>` or `addition:<recipe_item_id>`.
    pub key: String,
    /// What to do, as the title shows it.
    pub text: String,
    /// When, as the detail shows it: "day 10".
    pub when: String,
    pub due: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub batch_id: i64,
    /// For the notification. The desktop shows its own.
    pub code: String,
    pub gravity: Option<GravityFeed>,
    pub temp: Option<Feed>,
    /// Every journal device bound to the batch, for [`super::Rule::Silent`].
    pub devices: Vec<String>,
    pub og: Option<Sg>,
    pub expected_fg: Option<ExpectedFg>,
    pub target_sg: Option<Sg>,
    pub temp_min_c: Option<f64>,
    pub temp_max_c: Option<f64>,
    /// When the band began, if it comes from a schedule step: until the beer gets into
    /// a newly ticked step's band, its near edge judges the approach, not the reading.
    pub band_since: Option<Timestamp>,
    pub step: Option<StepWatch>,
    pub reminders: Vec<ReminderWatch>,
    pub stability: StabilityParams,
    pub health: HealthParams,
    pub params: AlertParams,
}

impl Watch {
    /// Whether a row from `device` can change any of this watch's verdicts.
    pub fn reads(&self, device: &str) -> bool {
        self.devices.iter().any(|d| d == device)
            || self.gravity.as_ref().is_some_and(|f| f.device == device)
            || self.temp.as_ref().is_some_and(|f| f.device == device)
    }
}

/// The whole set, as `PUT /watches` carries it and `brewd` stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchSet {
    pub v: u64,
    pub watches: Vec<Watch>,
}

/// Nothing watched, at this build's version — what a `brewd` with no state serves.
impl Default for WatchSet {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl WatchSet {
    pub fn new(watches: Vec<Watch>) -> Self {
        Self {
            v: WATCH_VERSION,
            watches,
        }
    }

    /// The version is checked before any field is read, so a newer set is reported as
    /// newer rather than as whichever of its fields fails first.
    pub fn from_json(json: &[u8]) -> Result<Self> {
        let invalid = |e: serde_json::Error| Error::InvalidWatch {
            reason: e.to_string(),
        };
        let value: serde_json::Value = serde_json::from_slice(json).map_err(invalid)?;
        let found = value.get("v");
        if found.and_then(serde_json::Value::as_u64) != Some(WATCH_VERSION) {
            return Err(Error::WatchVersion {
                found: found.map_or_else(|| "none".into(), |v| v.to_string()),
            });
        }
        let set: Self = serde_json::from_value(value).map_err(invalid)?;
        set.check()?;
        Ok(set)
    }

    fn check(&self) -> Result<()> {
        let invalid = |reason: String| Err(Error::InvalidWatch { reason });
        let mut ids = std::collections::HashSet::new();
        for w in &self.watches {
            if !ids.insert(w.batch_id) {
                return invalid(format!("batch {} is watched twice", w.batch_id));
            }
            if let (Some(lo), Some(hi)) = (w.temp_min_c, w.temp_max_c) {
                if lo > hi {
                    return invalid(format!("batch {}: temp band is inverted", w.batch_id));
                }
            }
            let bounds = [w.temp_min_c, w.temp_max_c];
            if bounds.iter().flatten().any(|t| !t.is_finite()) {
                return invalid(format!("batch {}: temp band is not finite", w.batch_id));
            }
            let p = &w.params;
            if !(p.temp_rate_delta_c.is_finite() && p.temp_rate_delta_c > 0.0)
                || p.temp_rate_window_secs <= 0
            {
                return invalid(format!("batch {}: temp rate is not positive", w.batch_id));
            }
            let approach = [p.temp_stall_c, p.temp_reverse_c];
            if !approach.iter().all(|c| c.is_finite() && *c > 0.0)
                || p.temp_stall_window_secs <= 0
                || p.temp_reverse_window_secs <= 0
            {
                return invalid(format!(
                    "batch {}: temp stall or reverse is not positive",
                    w.batch_id
                ));
            }
            if p.overdue_grace_secs < 0 {
                return invalid(format!("batch {}: overdue grace is negative", w.batch_id));
            }
            let mut keys = std::collections::HashSet::new();
            if let Some(dup) = w.reminders.iter().find(|r| !keys.insert(&r.key)) {
                return invalid(format!(
                    "batch {}: {} is watched twice",
                    w.batch_id, dup.key
                ));
            }
            if let Some(h) = w.step.as_ref().and_then(|s| s.min_hours) {
                if !(h.is_finite() && h >= 0.0) {
                    return invalid(format!("batch {}: step min_hours is {h}", w.batch_id));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn watch(batch_id: i64) -> Watch {
        Watch {
            batch_id,
            code: format!("SELTZER-{batch_id:03}"),
            gravity: Some(GravityFeed {
                device: "ispindel".into(),
                column: "gravity".into(),
                since: Timestamp::from_secs(0),
                unit: IspindelUnit::Sg,
            }),
            temp: Some(Feed {
                device: "esp32".into(),
                column: "vessel_temp".into(),
                since: Timestamp::from_secs(0),
            }),
            devices: vec!["ispindel".into(), "esp32".into()],
            og: Some(Sg::new_unchecked(1.040)),
            expected_fg: None,
            target_sg: None,
            temp_min_c: Some(16.0),
            temp_max_c: Some(20.0),
            band_since: None,
            step: None,
            reminders: Vec::new(),
            stability: StabilityParams::default(),
            health: HealthParams::default(),
            params: AlertParams::default(),
        }
    }

    #[test]
    fn the_empty_default_carries_the_version() {
        assert_eq!(WatchSet::default().v, WATCH_VERSION);
    }

    #[test]
    fn a_set_round_trips_with_its_version() {
        let set = WatchSet::new(vec![watch(1), watch(2)]);
        let json = serde_json::to_vec(&set).unwrap();
        assert_eq!(WatchSet::from_json(&json).unwrap(), set);
    }

    #[test]
    fn another_version_is_refused_before_its_fields_are_read() {
        for v in [WATCH_VERSION - 1, WATCH_VERSION + 1] {
            let json = format!(r#"{{"v":{v},"watches":[{{"nonsense":1}}]}}"#);
            let err = WatchSet::from_json(json.as_bytes()).unwrap_err();
            assert_eq!(err.code(), "alert.watch_version");
        }
        let err = WatchSet::from_json(br#"{"watches":[]}"#).unwrap_err();
        assert_eq!(err.code(), "alert.watch_version");
    }

    #[test]
    fn an_unknown_field_is_refused_not_dropped() {
        let mut value = serde_json::to_value(WatchSet::new(vec![watch(1)])).unwrap();
        value["watches"][0]["temp_rate"] = 1.into();
        let err = WatchSet::from_json(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(err.code(), "alert.invalid_watch");
    }

    #[test]
    fn a_set_without_the_approach_params_reads_with_their_defaults() {
        let mut value = serde_json::to_value(WatchSet::new(vec![watch(1)])).unwrap();
        let params = value["watches"][0]["params"].as_object_mut().unwrap();
        for key in [
            "temp_stall_c",
            "temp_stall_window_secs",
            "temp_reverse_c",
            "temp_reverse_window_secs",
        ] {
            params.remove(key).unwrap();
        }
        let set = WatchSet::from_json(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(set.watches[0].params, AlertParams::default());
    }

    #[test]
    fn a_non_positive_approach_param_is_refused() {
        let mut w = watch(1);
        w.params.temp_stall_c = 0.0;
        let set = WatchSet::new(vec![w]);
        let err = WatchSet::from_json(&serde_json::to_vec(&set).unwrap()).unwrap_err();
        assert!(err.to_string().contains("stall or reverse"), "{err}");
    }

    #[test]
    fn a_batch_twice_or_an_inverted_band_is_refused() {
        let twice = WatchSet::new(vec![watch(1), watch(1)]);
        let err = WatchSet::from_json(&serde_json::to_vec(&twice).unwrap()).unwrap_err();
        assert!(err.to_string().contains("twice"), "{err}");

        let mut twice = watch(1);
        let reminder = ReminderWatch {
            key: "reminder:1".into(),
            text: "Taste".into(),
            when: "day 10".into(),
            due: Timestamp::from_secs(0),
        };
        twice.reminders = vec![reminder.clone(), reminder];
        let set = WatchSet::new(vec![twice]);
        let err = WatchSet::from_json(&serde_json::to_vec(&set).unwrap()).unwrap_err();
        assert!(
            err.to_string().contains("reminder:1 is watched twice"),
            "{err}"
        );

        let mut inverted = watch(1);
        inverted.temp_min_c = Some(22.0);
        let set = WatchSet::new(vec![inverted]);
        let err = WatchSet::from_json(&serde_json::to_vec(&set).unwrap()).unwrap_err();
        assert!(err.to_string().contains("inverted"), "{err}");
    }
}
