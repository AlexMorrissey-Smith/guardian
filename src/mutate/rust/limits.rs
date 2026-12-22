//! The limits that a project's `.config/nextest.toml` puts on tests beside each other: a
//! `test-group` with `max-threads`, and `threads-required`. Mutation testing runs each test
//! itself, so it has to keep them too: two tests that each want the screen, or a fixed port,
//! would fail beside each other, and be taken for tests that catch a mutant.
//!
//! nextest says which tests a filter names, so guardian doesn't read its language.
//!
//! R3 exception: guardian is a short-lived tool. It allocates what each file and command
//! needs, and the operating system takes it all back when it exits.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, PoisonError};

/// One `[[profile.default.overrides]]` that sets a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub filter: String,
    /// Its test group's place in [`Settings::groups`].
    group: Option<usize>,
    threads: Option<usize>,
}

/// What the file says about limits. nextest's own default is one thread for each test.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// The most threads that each group's tests may take together.
    groups: Vec<usize>,
    pub rules: Vec<Rule>,
}

/// What one test takes while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Need {
    group: Option<usize>,
    threads: usize,
}

/// A test, by its package, its binary's target and its name.
pub type Key = (String, String, String);

/// What each test that isn't an ordinary one takes.
pub type Needs = BTreeMap<Key, Need>;

impl Need {
    pub const ORDINARY: Need = Need {
        group: None,
        threads: 1,
    };
}

/// Reads the settings from the file's text.
pub fn settings(text: &str) -> Result<Settings, String> {
    let file: toml::Table = text.parse().map_err(|error| format!("{error}"))?;
    let groups = file.get("test-groups").and_then(toml::Value::as_table);
    let groups: BTreeMap<&str, usize> = groups
        .into_iter()
        .flatten()
        .filter_map(|(name, group)| Some((name.as_str(), threads(group.get("max-threads")?)?)))
        .collect();
    let names: Vec<&str> = groups.keys().copied().collect();
    let default = file.get("profile").and_then(|all| all.get("default"));
    let overrides = default.and_then(|default| default.get("overrides"));
    let overrides = overrides.and_then(toml::Value::as_array);
    let rule = |one: &toml::Value| {
        let group_name = one.get("test-group").and_then(toml::Value::as_str);
        let rule = Rule {
            filter: one.get("filter")?.as_str()?.to_owned(),
            group: group_name.and_then(|wanted| names.iter().position(|name| *name == wanted)),
            threads: one.get("threads-required").and_then(threads),
        };
        (rule.group.is_some() || rule.threads.is_some()).then_some(rule)
    };
    let rules: Vec<Rule> = overrides.into_iter().flatten().filter_map(rule).collect();
    let groups: Vec<usize> = groups.into_values().collect();
    assert_eq!(groups.len(), names.len());
    assert!(
        rules
            .iter()
            .all(|found| found.group.is_none_or(|at| at < groups.len()))
    );
    Ok(Settings { groups, rules })
}

/// A number of threads. The words that nextest takes for one all stand for the whole machine.
fn threads(value: &toml::Value) -> Option<usize> {
    let count = match value {
        toml::Value::Integer(count) => usize::try_from(*count).ok()?.max(1),
        toml::Value::String(_) => usize::MAX,
        toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_)
        | toml::Value::Array(_)
        | toml::Value::Table(_) => return None,
    };
    assert!(count > 0, "a test takes a thread");
    assert!(count == 1 || !matches!(value, toml::Value::Integer(one) if *one < 2));
    Some(count)
}

/// Adds what `rule` says of the tests that nextest lists as matching its filter. The first rule
/// that sets something for a test wins, as in nextest.
pub fn add(needs: &mut Needs, rule: &Rule, listed: &str) -> Result<(), String> {
    let listed: serde_json::Value =
        serde_json::from_str(listed).map_err(|error| format!("its list: {error}"))?;
    let suites = listed["rust-suites"].as_object();
    let suites = suites.ok_or("its list has no `rust-suites`")?;
    for suite in suites.values() {
        let text = |name: &str| suite[name].as_str().unwrap_or_default().to_owned();
        let tests = suite["testcases"].as_object().into_iter().flatten();
        for (test, case) in tests {
            if case["filter-match"]["status"].as_str() != Some("matches") {
                continue;
            }
            let key = (text("package-name"), text("binary-name"), test.clone());
            let need = needs.entry(key).or_insert(Need {
                group: None,
                threads: 0,
            });
            need.group = need.group.or(rule.group);
            if need.threads == 0 {
                need.threads = rule.threads.unwrap_or(0);
            }
        }
    }
    assert!(needs.keys().all(|(_, _, test)| !test.is_empty()));
    assert!(!rule.filter.is_empty(), "nextest was asked for its tests");
    Ok(())
}

/// What a test takes, by its place in the project.
pub fn need_of(needs: &Needs, key: &Key) -> Need {
    let found = needs.get(key).copied().unwrap_or(Need::ORDINARY);
    let need = Need {
        threads: found.threads.max(1),
        ..found
    };
    assert!(need.threads > 0, "a test takes a thread");
    assert_eq!(need.group, found.group);
    need
}

#[derive(Debug)]
struct InUse {
    threads: usize,
    groups: Vec<usize>,
}

/// Lets a test start once there is room for it among those that are running.
#[derive(Debug)]
pub struct Gate {
    /// How many threads there are for tests: one for each worker.
    threads_max: usize,
    groups_max: Vec<usize>,
    in_use: Mutex<InUse>,
    freed: Condvar,
}

/// A test's room, until it is dropped.
#[derive(Debug)]
pub struct Room<'a> {
    gate: &'a Gate,
    threads: usize,
    /// Its group, and how many of the group's threads it has.
    group: Option<(usize, usize)>,
}

impl Gate {
    pub fn new(workers: usize, settings: &Settings) -> Gate {
        assert!(workers > 0, "something runs the tests");
        assert!(
            settings.groups.iter().all(|&most| most > 0),
            "a group's tests can run"
        );
        Gate {
            threads_max: workers,
            groups_max: settings.groups.clone(),
            in_use: Mutex::new(InUse {
                threads: 0,
                groups: vec![0; settings.groups.len()],
            }),
            freed: Condvar::new(),
        }
    }

    /// Waits until the test fits. One that wants more than there is gets all of it, by itself.
    pub fn enter(&self, need: Need) -> Room<'_> {
        let threads = need.threads.min(self.threads_max);
        let group = need.group.map(|at| {
            let most = self.groups_max[at];
            (at, need.threads.min(most))
        });
        let held = self.in_use.lock().unwrap_or_else(PoisonError::into_inner);
        let is_full = |now: &mut InUse| {
            now.threads + threads > self.threads_max
                || group.is_some_and(|(at, taken)| now.groups[at] + taken > self.groups_max[at])
        };
        let waited = self.freed.wait_while(held, is_full);
        let mut in_use = waited.unwrap_or_else(PoisonError::into_inner);
        in_use.threads += threads;
        if let Some((at, taken)) = group {
            in_use.groups[at] += taken;
        }
        assert!(in_use.threads <= self.threads_max);
        assert!(threads > 0, "a test takes a thread");
        Room {
            gate: self,
            threads,
            group,
        }
    }
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        assert!(self.threads > 0, "a test takes a thread");
        let in_use = self.gate.in_use.lock();
        let mut in_use = in_use.unwrap_or_else(PoisonError::into_inner);
        assert!(in_use.threads >= self.threads, "it had them");
        in_use.threads -= self.threads;
        if let Some((at, taken)) = self.group {
            in_use.groups[at] -= taken;
        }
        drop(in_use);
        self.gate.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FILE: &str = "[profile.default]\nretries = 0\n\
        [test-groups.screen]\nmax-threads = 1\n\
        [[profile.default.overrides]]\nfilter = 'test(/^window/)'\ntest-group = 'screen'\n\
        [[profile.default.overrides]]\nfilter = 'test(a)'\nslow-timeout = '60s'\n\
        [[profile.default.overrides]]\nfilter = 'test(b)'\nthreads-required = 'num-cpus'\n";

    /// Only the overrides that limit something are rules, each with its group.
    #[test]
    fn limits_are_read() {
        let found = settings(FILE).expect("it is TOML");
        assert_eq!(found.groups, [1]);
        let filters: Vec<&str> = found.rules.iter().map(|rule| &*rule.filter).collect();
        assert_eq!(filters, ["test(/^window/)", "test(b)"]);
        assert_eq!(found.rules[0].group, Some(0));
        assert_eq!(found.rules[1].threads, Some(usize::MAX));
        assert_eq!(settings("[profile.ci]\n"), Ok(Settings::default()));
        assert!(settings("= 1").is_err());
    }

    /// The tests that nextest lists as matching have the first rule's limit; others have none.
    #[test]
    fn listed_tests_get_their_limits() {
        let settings = settings(FILE).expect("it is TOML");
        let list = |test: &str| {
            serde_json::json!({ "rust-suites": { "a::it": {
                "package-name": "a", "binary-name": "it", "testcases": {
                    test: { "filter-match": { "status": "matches" } },
                    "plain": { "filter-match": { "status": "mismatch" } },
                },
            } } })
            .to_string()
        };
        let mut needs = Needs::new();
        for rule in &settings.rules {
            assert_eq!(add(&mut needs, rule, &list("window_b")), Ok(()));
        }
        let key = |test: &str| ("a".to_owned(), "it".to_owned(), test.to_owned());
        let need = need_of(&needs, &key("window_b"));
        assert_eq!((need.group, need.threads), (Some(0), usize::MAX));
        assert_eq!(need_of(&needs, &key("plain")), Need::ORDINARY);
        assert!(add(&mut needs, &settings.rules[0], "{}").is_err());
    }

    /// Two tests of a group with one thread never run at once, and all of them do run.
    #[test]
    fn a_group_takes_turns() {
        let settings = settings(FILE).expect("it is TOML");
        let gate = Gate::new(4, &settings);
        let need = Need {
            group: Some(0),
            threads: 1,
        };
        let (inside, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let _room = gate.enter(need);
                    assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    inside.fetch_sub(1, Ordering::SeqCst);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(done.load(Ordering::SeqCst), 4);
        let all = Need {
            group: None,
            threads: usize::MAX,
        };
        assert_eq!(gate.enter(all).threads, 4);
    }
}
