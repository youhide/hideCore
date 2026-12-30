//! Containers that ended with an error though nobody had asked them to end. Docker's list
//! cannot tell: a program that was stopped may end with any code. Its events do, which say
//! first who was told to end.

use std::collections::BTreeSet;

use hidecore_core::kubernetes::POD_LABEL;
use serde_json::Value;

/// How many are kept, the newest.
pub const MOST: usize = 32;

/// A container that ended by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fall {
    /// Of all since hideCore's app runs: a later one has a higher number.
    pub number: u64,
    pub id: String,
    pub name: String,
    /// What it ended with.
    pub code: i64,
    /// The memory that it may have was used up, and Linux ended something in it.
    pub out_of_memory: bool,
}

/// What Docker's events said so far of containers that have not ended.
#[derive(Debug, Default)]
pub struct Falls {
    told_to_end: BTreeSet<String>,
    /// Somebody follows it in a terminal, and sees how it ends.
    attached: BTreeSet<String>,
    out_of_memory: BTreeSet<String>,
}

/// The signals that a program is told something with, other than to end: `SIGHUP`,
/// `SIGUSR1`, `SIGUSR2`, `SIGCONT` and `SIGWINCH`.
const NOT_TO_END: [&str; 5] = ["1", "10", "12", "18", "28"];

impl Falls {
    /// Takes the next event. The number of a fall is for the caller to give.
    pub fn hear(&mut self, event: &Value) -> Option<Fall> {
        if event["Type"] != "container" {
            return None;
        }
        let actor = &event["Actor"];
        let id = actor["ID"].as_str()?;
        let attributes = &actor["Attributes"];
        match event["Action"].as_str()? {
            "kill" => {
                let signal = attributes["signal"].as_str().unwrap_or_default();
                if !NOT_TO_END.contains(&signal) {
                    self.told_to_end.insert(id.to_owned());
                }
            }
            "attach" => {
                self.attached.insert(id.to_owned());
            }
            "detach" => {
                self.attached.remove(id);
            }
            "oom" => {
                self.out_of_memory.insert(id.to_owned());
            }
            "die" => {
                let told = self.told_to_end.remove(id);
                let attached = self.attached.remove(id);
                let out_of_memory = self.out_of_memory.remove(id);
                let code = attributes["exitCode"].as_str()?.parse().ok()?;
                // A pod's come and go as Kubernetes sees fit.
                let in_pod = !attributes[POD_LABEL].is_null();
                if code == 0 || told || attached || in_pod {
                    return None;
                }
                return Some(Fall {
                    number: 0,
                    id: id.to_owned(),
                    name: attributes["name"].as_str().unwrap_or(id).to_owned(),
                    code,
                    out_of_memory,
                });
            }
            "destroy" => {
                self.told_to_end.remove(id);
                self.attached.remove(id);
                self.out_of_memory.remove(id);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(action: &str, attributes: Value) -> Value {
        let mut all = json!({ "name": "web" });
        let more = attributes.as_object().expect("an object").clone();
        all.as_object_mut().expect("an object").extend(more);
        json!({
            "Type": "container",
            "Action": action,
            "Actor": { "ID": "abc", "Attributes": all },
        })
    }

    fn last(events: &[(&str, Value)]) -> Option<Fall> {
        let mut falls = Falls::default();
        let heard = events
            .iter()
            .map(|(action, attributes)| falls.hear(&event(action, attributes.clone())));
        heard.last().expect("an event")
    }

    #[test]
    fn one_that_ends_by_itself_with_an_error_fell() {
        let died = |code: &str| ("die", json!({ "exitCode": code }));
        let fall = last(&[("start", json!({})), died("1")]).expect("a fall");
        assert_eq!((&*fall.name, &*fall.id, fall.code), ("web", "abc", 1));
        assert!(!fall.out_of_memory);
        let fall = last(&[("oom", json!({})), died("137")]).expect("a fall");
        assert!(fall.out_of_memory);
        // A program that reads its settings again was not told to end.
        let signal = |number: &str| ("kill", json!({ "signal": number }));
        assert!(last(&[signal("1"), died("2")]).is_some());

        assert_eq!(last(&[died("0")]), None);
        for number in ["2", "9", "15"] {
            assert_eq!(last(&[signal(number), died("137")]), None);
        }
        // In a terminal it is seen there.
        assert_eq!(last(&[("attach", json!({})), died("1")]), None);
        assert!(last(&[("attach", json!({})), ("detach", json!({})), died("1")]).is_some());
        let of_a_pod = json!({ "exitCode": "1", POD_LABEL: "7" });
        assert_eq!(last(&[("die", of_a_pod)]), None);
    }

    /// Who was stopped once may still fall after the next start.
    #[test]
    fn what_was_said_counts_for_one_end() {
        let mut falls = Falls::default();
        let died = event("die", json!({ "exitCode": "1" }));
        falls.hear(&event("kill", json!({ "signal": "15" })));
        assert_eq!(falls.hear(&died), None);
        assert!(falls.hear(&died).is_some());
        // An image's events have actions of the same names.
        let mut image = died.clone();
        image["Type"] = "image".into();
        assert_eq!(falls.hear(&image), None);
    }
}
