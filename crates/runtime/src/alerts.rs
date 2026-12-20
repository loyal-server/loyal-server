//! Checks the admins' rules over the metrics once a minute, from a thread of its
//! own, so that alerts fire also while nobody looks.

use std::sync::Arc;
use std::time::Duration;

use app_data::alerts::{Alerts, HISTORY_DAYS, Metric, Rule};
use app_data::telemetry::{Kind, Reader, Summary};
use app_data::{ALERTS, Folder};

use crate::Result;
use crate::log::{log_error, log_warn};
use crate::text::printable;

const MINUTE: i64 = 60_000;
/// After the start of a minute, so that the sums of the one before are stored.
const LATE: i64 = 10_000;
/// Calls that a share or a time needs to say something.
const ENOUGH_CALLS: i64 = 20;

/// The value of a rule's metric over `sum`. `None` if there is too little to say.
fn measure(metric: Metric, sum: &Summary) -> Option<f64> {
    let enough = sum.calls >= ENOUGH_CALLS;
    match metric {
        Metric::Calls => Some(sum.calls as f64),
        Metric::Errors => Some(sum.errors as f64),
        Metric::Refused => Some(sum.refused as f64),
        Metric::Limited => Some(sum.limited as f64),
        Metric::ErrorShare => enough.then(|| sum.errors as f64 * 100.0 / sum.calls as f64),
        Metric::Slow => enough
            .then(|| sum.took.percentile(0.95))
            .flatten()
            .map(|micros| micros / 1000.0),
    }
}

/// Checks every rule at `now`, over the whole minutes before it. `since` is when
/// the server started. `endpoints` are the app's, if they are known.
fn check(
    alerts: &Alerts,
    reader: &Reader,
    endpoints: Option<&[String]>,
    since: i64,
    now: i64,
) -> Result<()> {
    let end = now / MINUTE;
    for rule in alerts.alert_rules()? {
        let gone = match (&rule.endpoint, endpoints) {
            (Some(name), Some(all)) => !all.contains(name),
            _ => false,
        };
        if rule.paused || gone {
            alerts.end_alert(&rule.id, now)?;
            continue;
        }
        let start = end - i64::from(rule.minutes);
        // A server that was down has no calls to show, which says nothing.
        if start * MINUTE < since {
            continue;
        }
        let mut sum = Summary::default();
        for ((kind, name), one) in reader.summaries_between(start * MINUTE, end * MINUTE)? {
            let wanted = rule.endpoint.as_ref().is_none_or(|wanted| *wanted == name);
            if kind == Kind::Endpoint && wanted {
                sum.merge(&one);
            }
        }
        let Some(value) = measure(rule.metric, &sum) else {
            continue;
        };
        let matches = match rule.below {
            true => value < rule.number,
            false => value > rule.number,
        };
        match matches {
            true => {
                if alerts.fire_alert(&rule, value, now)? {
                    say(&rule, value);
                }
            }
            false => alerts.end_alert(&rule.id, now)?,
        }
    }
    alerts.trim_alerts(now - HISTORY_DAYS * 24 * 60 * MINUTE)
}

/// So that whoever collects the logs can act on it.
fn say(rule: &Rule, value: f64) {
    log_warn!(
        "alert: {}: {} is {}, {} {}",
        printable(&rule.name),
        rule.metric.name(),
        (value * 10.0).round() / 10.0,
        if rule.below { "below" } else { "above" },
        rule.number,
    );
}

/// Goes on for as long as the process. Makes no file: until the first rule is
/// written there is none.
pub fn watch_alerts(data: Arc<Folder>, endpoints: Option<Vec<String>>) {
    let since = crate::report::now();
    let work = move || {
        let mut last_problem = None;
        loop {
            let now = crate::report::now();
            let next = (now - LATE) / MINUTE * MINUTE + MINUTE + LATE;
            std::thread::sleep(Duration::from_millis((next - now).max(1000) as u64));
            let once = || -> Result<()> {
                if !data.has(ALERTS) {
                    return Ok(());
                }
                // Without telemetry, no calls would look like none were made.
                let Some(reader) = data.telemetry_reader()? else {
                    return Ok(());
                };
                let now = crate::report::now();
                check(&data.alerts()?, &reader, endpoints.as_deref(), since, now)
            };
            let problem = once().err();
            if problem != last_problem {
                if let Some(problem) = &problem {
                    log_error!("alerts cannot be checked: {problem}");
                }
                last_problem = problem;
            }
        }
    };
    let thread = std::thread::Builder::new().name("alerts".into());
    if let Err(error) = thread.spawn(work) {
        log_error!("alerts will not be checked: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use app_data::telemetry::{Telemetry, Times};
    use tempfile::TempDir;

    use super::*;

    /// 2026-12-18, at the start of a minute.
    const NOW: i64 = 1_797_586_200_000;

    fn rule(id: &str, metric: Metric, number: f64) -> Rule {
        Rule {
            id: id.into(),
            name: id.into(),
            metric,
            endpoint: None,
            minutes: 5,
            below: false,
            number,
            paused: false,
        }
    }

    fn calls(telemetry: &mut Telemetry, minute: i64, name: &str, calls: i64, errors: i64) {
        let mut took = Times::default();
        (0..calls).for_each(|_| took.add(200_000));
        let sum = Summary {
            calls,
            errors,
            took,
            ..Summary::default()
        };
        let key = (NOW / MINUTE + minute, Kind::Endpoint, name.to_string());
        telemetry
            .add_summaries(&BTreeMap::from([(key, sum)]))
            .unwrap();
    }

    struct Test {
        alerts: Alerts,
        reader: Reader,
        telemetry: Telemetry,
        _folder: TempDir,
    }

    impl Test {
        fn new() -> Self {
            let parent = TempDir::new().unwrap();
            let folder = Folder::new(parent.path().join("data"));
            let telemetry = folder.telemetry().unwrap();
            Self {
                alerts: folder.alerts().unwrap(),
                reader: folder.telemetry_reader().unwrap().unwrap(),
                telemetry,
                _folder: parent,
            }
        }

        /// Checks `minute` minutes after `NOW`, with a server that started
        /// long before.
        fn check(&self, minute: i64) {
            let names = ["a".to_string(), "b".to_string()];
            let now = NOW + minute * MINUTE + LATE;
            check(&self.alerts, &self.reader, Some(&names), 0, now).unwrap();
        }

        /// The names of rules that fire, and their worst values.
        fn firing(&self) -> Vec<(String, f64)> {
            let all = self.alerts.alerts(100).unwrap();
            let firing = all.into_iter().filter(|alert| alert.ended.is_none());
            firing.map(|alert| (alert.name, alert.worst)).collect()
        }
    }

    #[test]
    fn an_alert_starts_keeps_the_worst_and_ends() {
        let mut test = Test::new();
        test.alerts
            .add_alert_rule(&rule("share", Metric::ErrorShare, 5.0))
            .unwrap();
        calls(&mut test.telemetry, 0, "a", 40, 4);
        // The minute that is still running is not looked at.
        test.check(0);
        assert_eq!(test.firing(), []);
        test.check(1);
        assert_eq!(test.firing(), [("share".to_string(), 10.0)]);
        calls(&mut test.telemetry, 1, "b", 40, 20);
        test.check(2);
        assert_eq!(test.firing(), [("share".to_string(), 30.0)]);
        // Too few calls neither clear nor fire.
        test.check(7);
        assert_eq!(test.firing().len(), 1);
        calls(&mut test.telemetry, 7, "a", 40, 0);
        test.check(8);
        assert_eq!(test.firing(), []);
        let history = test.alerts.alerts(100).unwrap();
        assert_eq!(history.len(), 1, "{history:?}");
        assert_eq!(history[0].ended, Some(NOW + 8 * MINUTE + LATE));
    }

    #[test]
    fn rules_look_at_their_endpoint_and_metric() {
        let mut test = Test::new();
        calls(&mut test.telemetry, 0, "a", 30, 3);
        let of = |id: &str, metric, number, endpoint: &str, below| Rule {
            endpoint: (!endpoint.is_empty()).then(|| endpoint.into()),
            below,
            ..rule(id, metric, number)
        };
        for one in [
            of("errors of a", Metric::Errors, 2.0, "a", false),
            of("errors of b", Metric::Errors, 2.0, "b", false),
            of("no calls of b", Metric::Calls, 1.0, "b", true),
            of("slow", Metric::Slow, 100.0, "", false),
            of("gone", Metric::Calls, 1.0, "removed", true),
        ] {
            test.alerts.add_alert_rule(&one).unwrap();
        }
        test.check(1);
        let mut names: Vec<_> = test.firing().into_iter().map(|one| one.0).collect();
        names.sort();
        assert_eq!(names, ["errors of a", "no calls of b", "slow"]);
    }

    #[test]
    fn changes_end_alerts_and_a_restart_starts_none() {
        let mut test = Test::new();
        let mut errors = rule("errors", Metric::Errors, 0.0);
        test.alerts.add_alert_rule(&errors).unwrap();
        calls(&mut test.telemetry, 0, "a", 1, 1);
        test.check(1);
        // Checked again, as after a restart.
        test.check(1);
        assert_eq!(test.alerts.alerts(100).unwrap().len(), 1);
        errors.number = 5.0;
        assert!(test.alerts.change_alert_rule(&errors, NOW).unwrap());
        assert_eq!(test.firing(), []);
        errors.number = 0.0;
        errors.paused = true;
        test.alerts.change_alert_rule(&errors, NOW).unwrap();
        test.check(1);
        assert_eq!(test.firing(), []);
        assert!(test.alerts.remove_alert_rule("errors", NOW).unwrap());
        assert_eq!(test.alerts.alerts(100).unwrap().len(), 1);
    }

    #[test]
    fn a_new_server_waits_for_a_whole_window() {
        let test = Test::new();
        let below = Rule {
            below: true,
            ..rule("silent", Metric::Calls, 1.0)
        };
        test.alerts.add_alert_rule(&below).unwrap();
        let start = |minute: i64| NOW + minute * MINUTE;
        check(&test.alerts, &test.reader, None, start(0), start(4) + LATE).unwrap();
        assert_eq!(test.firing(), []);
        check(&test.alerts, &test.reader, None, start(0), start(5) + LATE).unwrap();
        assert_eq!(test.firing().len(), 1);
    }

    #[test]
    fn wrong_rules_are_refused() {
        let test = Test::new();
        for wrong in [
            rule("", Metric::Calls, 1.0),
            rule("share", Metric::ErrorShare, 101.0),
            rule("number", Metric::Calls, -1.0),
            rule("number", Metric::Calls, f64::NAN),
            Rule {
                minutes: 7,
                ..rule("window", Metric::Calls, 1.0)
            },
        ] {
            assert!(test.alerts.add_alert_rule(&wrong).is_err(), "{wrong:?}");
        }
        for number in 0..50 {
            let one = rule(&number.to_string(), Metric::Calls, 1.0);
            test.alerts.add_alert_rule(&one).unwrap();
        }
        let more = test
            .alerts
            .add_alert_rule(&rule("more", Metric::Calls, 1.0));
        assert!(more.unwrap_err().contains("at most 50"));
    }
}
