//! Test suite definitions, YAML serialization, and test case loading.

use anyhow::{Context as _, bail, ensure};
use camino::Utf8PathBuf;
use ignore::{WalkBuilder, overrides::OverrideBuilder};
use itertools::{EitherOrBoth, Itertools as _};
use maplit::hashmap;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    hash::Hash,
    path::Path,
    str::FromStr,
    sync::Arc,
    time::Duration,
};
use url::Url;

/// Test suite configuration for a competitive programming problem.
#[derive(Deserialize, Serialize, Debug, PartialEq)]
#[serde(tag = "type")]
pub enum TestSuite {
    /// Standard batch-judged problem where each test case feeds `stdin` and checks `stdout`.
    Batch(BatchTestSuite),
    /// Interactive (reactive) problem where the solution communicates dynamically with a judge.
    Interactive(InteractiveTestSuite),
    /// Problem that does not accept source code submissions through standard judging.
    Unsubmittable,
}

impl TestSuite {
    /// Serializes this test suite into a human-friendly YAML document.
    ///
    /// For [`Self::Batch`], simple multi-line `in` and `out` values are formatted as literal or
    /// folded YAML block scalars whenever doing so round-trips losslessly.
    ///
    /// # Panics
    ///
    /// Panics if the serialization fails, which should not happen.
    #[must_use]
    #[expect(clippy::too_many_lines)]
    pub fn to_yaml_pretty(&self) -> String {
        fn to_yaml(value: &impl Serialize) -> Result<String, serde_saphyr::SerializeError> {
            // quoted strings rather than block scalars, as before; `in` and `out` are written by
            // `key_value_in_literal_style`
            let mut options = serde_saphyr::SerializerOptions::default();
            options.prefer_block_scalars = false;
            serde_saphyr::to_string_with_options(value, options)
        }

        fn from_yaml<'de, T: Deserialize<'de>>(yaml: &'de str) -> Result<T, serde_saphyr::Error> {
            // reads back our own output, so the limits against untrusted input are not needed
            let mut options = serde_saphyr::Options::default();
            options.budget = None;
            serde_saphyr::from_str_with_options(yaml, options)
        }

        fn key_value(
            key: &str,
            value: impl Serialize,
        ) -> Result<String, serde_saphyr::SerializeError> {
            let acc = to_yaml(&hashmap!(key => value))?;
            debug_assert!(acc.ends_with('\n'));
            Ok(acc)
        }

        fn key_value_in_literal_style(
            key: &str,
            value: &str,
        ) -> Result<String, serde_saphyr::SerializeError> {
            (|| -> _ {
                if !value
                    .chars()
                    .all(|c| c == ' ' || c == '\n' || !(c.is_whitespace() || c.is_control()))
                {
                    return None;
                }

                let mut acc = format!("{}: ", to_yaml(&key).ok()?.trim_end_matches('\n'));

                acc += if value.ends_with('\n') { "|\n" } else { ">\n" };

                for line in value.lines() {
                    acc += "  ";
                    acc += line;
                    acc += "\n";
                }

                if from_yaml::<HashMap<String, String>>(&acc).ok()?
                    != hashmap!(key.to_owned() => value.to_owned())
                {
                    return None;
                }

                Some(Ok(acc))
            })()
            .unwrap_or_else(|| key_value(key, value))
        }

        if let Self::Batch(suite) = self {
            (|| -> _ {
                let mut yaml = "---\n".to_owned();

                yaml += &key_value("type", "Batch").ok()?;
                yaml += &key_value(
                    "timelimit",
                    serde_saphyr::NullableTilde(suite.timelimit.map(serde_fn::FriendlyDuration)),
                )
                .ok()?;
                yaml += &key_value("match", &suite.r#match).ok()?;

                yaml += if suite.cases.is_empty() {
                    "\ncases: []\n"
                } else {
                    "\ncases:\n"
                };

                for case in &suite.cases {
                    let mut part = String::new();

                    if let Some(name) = &case.name {
                        part += &key_value("name", name).ok()?;
                    }

                    part += &key_value_in_literal_style("in", &case.r#in).ok()?;

                    if let Some(out) = &case.out {
                        part += &key_value_in_literal_style("out", out).ok()?;
                    }

                    if let Some(timelimit) = case.timelimit {
                        part +=
                            &key_value("timelimit", serde_fn::FriendlyDuration(timelimit)).ok()?;
                    }

                    if let Some(r#match) = &case.r#match {
                        part += &key_value("match", r#match).ok()?;
                    }

                    for (i, line) in part.lines().enumerate() {
                        yaml += match i {
                            0 => "  - ",
                            _ => "    ",
                        };
                        yaml += line;
                        yaml += "\n";
                    }
                }

                if suite.extend.is_empty() {
                    yaml += "\nextend: []\n";
                } else {
                    yaml += "\nextend:\n";

                    for line in to_yaml(&suite.extend).ok()?.lines() {
                        yaml += "  ";
                        yaml += line;
                        yaml += "\n";
                    }
                }

                if from_yaml::<Self>(&yaml).ok()? != *self {
                    return None;
                }

                Some(Ok(yaml))
            })()
            .unwrap_or_else(|| to_yaml(self).map(|yaml| format!("---\n{yaml}")))
        } else {
            to_yaml(self).map(|yaml| format!("---\n{yaml}"))
        }
        .unwrap_or_else(|e| panic!("failed to serialize: {e}"))
    }
}

/// Test suite definition for a batch-judged problem.
#[derive(Deserialize, Serialize, Debug, PartialEq)]
pub struct BatchTestSuite {
    /// Default execution time limit applied to test cases that do not specify their own.
    #[serde(default, with = "serde_fn::option_duration")]
    pub timelimit: Option<Duration>,
    /// Default output comparison strategy applied to test cases that do not specify their own.
    pub r#match: Match,
    /// Inline test cases (typically sample cases extracted from a problem statement).
    #[serde(default)]
    pub cases: Vec<PartialBatchTestCase>,
    /// External sources of additional test cases merged when loading the suite.
    #[serde(default)]
    pub extend: Vec<Additional>,
}

impl BatchTestSuite {
    /// Loads inline and extended test cases, optionally filtering named cases by `names`, and
    /// applies suite-level defaults to produce [`BatchTestCase`]s.
    ///
    /// Relative paths in [`Additional::Text`] entries are resolved against `parent_dir`, and
    /// [`Additional::SystemTestCases`] entries are loaded via `prepare_system_test_cases`.
    ///
    /// # Errors
    ///
    /// Returns an error if the test cases specified in `extend` cannot be loaded or if `names`
    /// contains a test case name that does not exist.
    pub fn load_test_cases<
        S: Borrow<str> + Eq + Hash,
        F: FnMut(Option<&Url>) -> anyhow::Result<Vec<PartialBatchTestCase>>,
    >(
        &self,
        parent_dir: &Path,
        mut names: Option<HashSet<S>>,
        mut prepare_system_test_cases: F,
    ) -> anyhow::Result<Vec<BatchTestCase>> {
        let mut cases = self.cases.clone();
        for extend in &self.extend {
            cases.extend(extend.load_test_cases(parent_dir, &mut prepare_system_test_cases)?);
        }

        let cases = cases
            .into_iter()
            .filter(
                |PartialBatchTestCase { name, .. }| match (names.as_mut(), name.as_ref()) {
                    (Some(names), Some(name)) => names.remove(name),
                    _ => true,
                },
            )
            .map(|case| BatchTestCase::new(case, self.timelimit, &self.r#match))
            .collect();

        if let Some(names) = names
            && !names.is_empty()
        {
            bail!(
                "No such test cases: {:?}",
                names.iter().map(Borrow::borrow).collect::<BTreeSet<_>>(),
            );
        }

        Ok(cases)
    }
}

/// Raw batch test case definition before suite-level defaults are resolved.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PartialBatchTestCase {
    /// Optional identifier for the test case (e.g. `"Sample 1"`).
    pub name: Option<String>,
    /// Input data fed to the program's standard input.
    #[serde(with = "serde_fn::arc_str")]
    pub r#in: Arc<str>,
    /// Expected standard output, or `None` if any output is accepted (or checked externally).
    #[serde(default, with = "serde_fn::option_arc_str")]
    pub out: Option<Arc<str>>,
    /// Per-case time limit override; falls back to [`BatchTestSuite::timelimit`] when `None`.
    #[serde(default, with = "serde_fn::option_duration")]
    pub timelimit: Option<Duration>,
    /// Per-case output comparison override; falls back to `BatchTestSuite::match` when `None`.
    pub r#match: Option<Match>,
}

/// Source of extra test cases referenced from [`BatchTestSuite::extend`].
#[derive(Deserialize, Serialize, Debug, PartialEq)]
#[serde(tag = "type")]
pub enum Additional {
    /// Test cases loaded from text files on disk matched by globs and paired by file stem.
    Text {
        /// Base directory path (resolved relative to `parent_dir` when loading).
        path: Utf8PathBuf,
        /// Gitignore-style glob pattern matching input files under `path`.
        r#in: String,
        /// Gitignore-style glob pattern matching expected output files under `path`.
        out: String,
        /// Optional time limit override applied to test cases loaded from this source.
        #[serde(
            default,
            with = "serde_fn::option_duration",
            skip_serializing_if = "Option::is_none"
        )]
        timelimit: Option<Duration>,
        /// Optional output comparison override applied to test cases loaded from this source.
        #[serde(skip_serializing_if = "Option::is_none")]
        r#match: Option<Match>,
    },
    /// System test cases retrieved through the callback passed to
    /// [`BatchTestSuite::load_test_cases`].
    SystemTestCases {
        /// Optional problem URL identifying which system test cases to prepare.
        #[serde(skip_serializing_if = "Option::is_none")]
        problem: Option<Url>,
    },
}

impl Additional {
    fn load_test_cases(
        &self,
        parent_dir: &Path,
        mut prepare_system_test_cases: impl FnMut(
            Option<&Url>,
        ) -> anyhow::Result<Vec<PartialBatchTestCase>>,
    ) -> anyhow::Result<Vec<PartialBatchTestCase>> {
        match self {
            Self::Text {
                path: base,
                r#in,
                out,
                r#match,
                timelimit,
            } => {
                let base = Path::new(base);
                let base = parent_dir.join(base.strip_prefix(".").unwrap_or(base));
                let base = base.strip_prefix(".").unwrap_or(&base);

                let mut cases = BTreeMap::<_, (Option<_>, Option<_>)>::new();

                let walk = |overrides| -> _ {
                    WalkBuilder::new(base)
                        .max_depth(Some(128))
                        .overrides(overrides)
                        .standard_filters(false)
                        .build()
                        .map::<anyhow::Result<_>, _>(|entry| {
                            let path = entry?.into_path();

                            if path.is_dir() {
                                return Ok(None);
                            }

                            let name = path
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();

                            let content = fs::read_to_string(&path)
                                .with_context(|| format!("Could not read {}", path.display()))?
                                .into();

                            Ok(Some((name, content)))
                        })
                        .filter_map(Result::transpose)
                };

                for result in walk(OverrideBuilder::new(base).add(r#in)?.build()?) {
                    let (name, content) = result?;
                    let (entry, _) = cases.entry(name.clone()).or_default();
                    ensure!(entry.is_none(), "Duplicated name: {name:?}");
                    *entry = Some(content);
                }

                for result in walk(OverrideBuilder::new(base).add(out)?.build()?) {
                    let (name, content) = result?;
                    let (_, entry) = cases.entry(name.clone()).or_default();
                    ensure!(entry.is_none(), "Duplicated name: {name:?}");
                    *entry = Some(content);
                }

                cases
                    .into_iter()
                    .map(|kv| {
                        let (name, r#in, out) = match kv {
                            (_, (None, None)) => unreachable!(),
                            (name, (None, Some(_))) => bail!("No input file for {name:?}"),
                            (name, (Some(r#in), out)) => (name, r#in, out),
                        };

                        Ok(PartialBatchTestCase {
                            name: Some(name),
                            r#in,
                            out,
                            timelimit: *timelimit,
                            r#match: r#match.clone(),
                        })
                    })
                    .collect()
            }
            Self::SystemTestCases { problem } => prepare_system_test_cases(problem.as_ref()),
        }
    }
}

/// Strategy used to compare actual program output against expected output.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub enum Match {
    /// Requires the entire standard output string to match the expected text exactly.
    Exact,
    /// Compares whitespace-separated tokens sequentially, ignoring differences in whitespace.
    SplitWhitespace,
    /// Compares output line by line via [`str::lines`], ignoring `\n` vs `\r\n` and a trailing
    /// newline.
    Lines,
    /// Compares whitespace-separated tokens on each line, accepting floating-point values within
    /// the configured tolerances and requiring exact equality for non-numeric tokens.
    Float {
        /// Maximum allowed relative error (`|(expected - actual) / actual|`); defaults to `0.0`
        /// when `None`.
        relative_error: Option<PositiveFinite<f64>>,
        /// Maximum allowed absolute error (`|expected - actual|`); defaults to `0.0` when `None`.
        absolute_error: Option<PositiveFinite<f64>>,
    },
    /// Validates output by invoking an external shell command with `INPUT`, `ACTUAL_OUTPUT`, and
    /// (when expected text is present) `EXPECTED_OUTPUT` environment variables set to file paths.
    Checker {
        /// Command string executed by `shell`.
        cmd: String,
        /// Shell interpreter used to run `cmd`.
        shell: CheckerShell,
    },
}

/// Shell interpreter used to execute a [`Match::Checker`] command.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, PartialOrd, Eq, Ord)]
pub enum CheckerShell {
    /// Executes the checker command with `bash -c`.
    Bash,
}

/// Test suite definition for an interactive (reactive) problem.
#[derive(Deserialize, Serialize, Debug, PartialEq)]
pub struct InteractiveTestSuite {
    /// Execution time limit for the solution, if known.
    #[serde(default, with = "serde_fn::option_duration")]
    pub timelimit: Option<Duration>,
}

/// Resolved batch test case ready to be executed by [`crate::judge::judge`].
#[derive(Debug, Clone, PartialEq)]
pub struct BatchTestCase {
    pub(crate) name: Option<String>,
    pub(crate) timelimit: Option<Duration>,
    pub(crate) input: Arc<str>,
    pub(crate) output: ExpectedOutput,
}

impl BatchTestCase {
    fn new(case: PartialBatchTestCase, timelimit: Option<Duration>, matching: &Match) -> Self {
        BatchTestCase {
            name: case.name,
            timelimit: case.timelimit.or(timelimit),
            input: case.r#in,
            output: ExpectedOutput::new(case.out, case.r#match.unwrap_or_else(|| matching.clone())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExpectedOutput {
    Deterministic(DeterministicExpectedOutput),
    Checker {
        text: Option<Arc<str>>,
        cmd: String,
        shell: CheckerShell,
    },
}

impl ExpectedOutput {
    fn new(text: Option<Arc<str>>, matching: Match) -> Self {
        match (text, matching) {
            (text, Match::Checker { cmd, shell }) => Self::Checker { text, cmd, shell },
            (Some(text), Match::Exact) => {
                Self::Deterministic(DeterministicExpectedOutput::Exact { text })
            }
            (Some(text), Match::SplitWhitespace) => {
                Self::Deterministic(DeterministicExpectedOutput::SplitWhitespace { text })
            }
            (Some(text), Match::Lines) => {
                Self::Deterministic(DeterministicExpectedOutput::Lines { text })
            }
            (
                Some(text),
                Match::Float {
                    relative_error,
                    absolute_error,
                },
            ) => Self::Deterministic(DeterministicExpectedOutput::Float {
                text,
                relative_error,
                absolute_error,
            }),
            (None, _) => Self::Deterministic(DeterministicExpectedOutput::Pass),
        }
    }

    pub(crate) fn is_float(&self) -> bool {
        matches!(
            self,
            Self::Deterministic(DeterministicExpectedOutput::Float { .. })
        )
    }

    pub(crate) fn expected_stdout(&self) -> Option<&str> {
        match self {
            Self::Deterministic(expected) => expected.expected_stdout(),
            Self::Checker { .. } => None,
        }
    }

    pub(crate) fn example(&self) -> Option<&str> {
        match self {
            Self::Checker { text, .. } => text.as_deref(),
            Self::Deterministic(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DeterministicExpectedOutput {
    Pass,
    Exact {
        text: Arc<str>,
    },
    SplitWhitespace {
        text: Arc<str>,
    },
    Lines {
        text: Arc<str>,
    },
    Float {
        text: Arc<str>,
        relative_error: Option<PositiveFinite<f64>>,
        absolute_error: Option<PositiveFinite<f64>>,
    },
}

impl DeterministicExpectedOutput {
    pub(crate) fn accepts(&self, actual: &str) -> bool {
        match self {
            Self::Pass => true,
            Self::Exact { text } => &**text == actual,
            Self::SplitWhitespace { text } => text.split_whitespace().eq(actual.split_whitespace()),
            Self::Lines { text } => text.lines().eq(actual.lines()),
            Self::Float {
                text,
                relative_error,
                absolute_error,
            } => {
                let (text, actual) = (text.lines(), actual.lines());
                let relative_error = relative_error.map_or(0.0, PositiveFinite::get);
                let absolute_error = absolute_error.map_or(0.0, PositiveFinite::get);

                text.zip_longest(actual).all(|zip| {
                    if let EitherOrBoth::Both(line1, line2) = zip {
                        let (words1, words2) = (line1.split_whitespace(), line2.split_whitespace());
                        words1.zip_longest(words2).all(|zip| match zip {
                            EitherOrBoth::Both(s1, s2) => {
                                match (s1.parse::<f64>(), s2.parse::<f64>()) {
                                    (Ok(v1), Ok(v2)) => {
                                        (v1 - v2).abs() <= absolute_error
                                            || ((v1 - v2) / v2).abs() <= relative_error
                                    }
                                    _ => s1 == s2,
                                }
                            }
                            EitherOrBoth::Left(_) | EitherOrBoth::Right(_) => false,
                        })
                    } else {
                        false
                    }
                })
            }
        }
    }

    pub(crate) fn expected_stdout(&self) -> Option<&str> {
        match self {
            Self::Pass => None,
            Self::Exact { text }
            | Self::SplitWhitespace { text }
            | Self::Lines { text }
            | Self::Float { text, .. } => Some(text),
        }
    }
}

/// Finite floating-point value with a positive sign bit, used for floating-point error tolerances.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PositiveFinite<F>(F);

impl PositiveFinite<f64> {
    fn new(value: f64) -> Option<Self> {
        if value.is_sign_positive() && value.is_finite() {
            Some(Self(value))
        } else {
            None
        }
    }

    pub(crate) fn get(self) -> f64 {
        self.0
    }
}

impl FromStr for PositiveFinite<f64> {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        Self::new(s.parse()?).with_context(|| "must be positive and finite")
    }
}

impl<'de> Deserialize<'de> for PositiveFinite<f64> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::new(f64::deserialize(deserializer)?)
            .ok_or_else(|| D::Error::custom("must be positive and finite"))
    }
}

mod serde_fn {
    use serde::Serialize;
    use std::time::Duration;

    /// `Option<Duration>` in the "friendly" format (e.g. `2s`, `1s 250ms`).
    pub(super) use jiff::fmt::serde::unsigned_duration::friendly::compact::optional as option_duration;

    /// `Duration` in the "friendly" format (e.g. `2s`, `1s 250ms`).
    #[derive(Serialize)]
    #[serde(transparent)]
    pub(super) struct FriendlyDuration(
        #[serde(with = "jiff::fmt::serde::unsigned_duration::friendly::compact::required")]
        pub(super) Duration,
    );

    pub(super) mod arc_str {
        use serde::{Deserialize, Deserializer, Serializer};
        use std::sync::Arc;

        pub(crate) fn serialize<S>(this: &Arc<str>, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            serializer.serialize_str(this)
        }

        pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Arc<str>, D::Error>
        where
            D: Deserializer<'de>,
        {
            String::deserialize(deserializer).map(Into::into)
        }
    }

    pub(super) mod option_arc_str {
        use serde::{Deserialize, Deserializer, Serializer};
        use std::sync::Arc;

        #[expect(clippy::ref_option)]
        pub(crate) fn serialize<S>(
            this: &Option<Arc<str>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            if let Some(s) = this {
                serializer.serialize_some(&**s)
            } else {
                serializer.serialize_none()
            }
        }

        pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Arc<str>>, D::Error>
        where
            D: Deserializer<'de>,
        {
            Option::<String>::deserialize(deserializer).map(|s| s.map(Into::into))
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testsuite::{
        Additional, BatchTestSuite, DeterministicExpectedOutput, Match, PartialBatchTestCase,
        PositiveFinite, TestSuite,
    };
    use pretty_assertions::{assert_eq, assert_str_eq};
    use std::time::Duration;

    #[test]
    fn atcoder_abc162_a() {
        test_serialize_deserialize(
            r"---
type: Batch
timelimit: 2s
match: Lines

cases:
  - name: Sample 1
    in: |
      117
    out: |
      Yes
  - name: Sample 2
    in: |
      123
    out: |
      No
  - name: Sample 3
    in: |
      777
    out: |
      Yes

extend: []
",
            &TestSuite::Batch(BatchTestSuite {
                timelimit: Some(Duration::from_secs(2)),
                r#match: Match::Lines,
                cases: vec![
                    PartialBatchTestCase {
                        name: Some("Sample 1".to_owned()),
                        r#in: "117\n".into(),
                        out: Some("Yes\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                    PartialBatchTestCase {
                        name: Some("Sample 2".to_owned()),
                        r#in: "123\n".into(),
                        out: Some("No\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                    PartialBatchTestCase {
                        name: Some("Sample 3".to_owned()),
                        r#in: "777\n".into(),
                        out: Some("Yes\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                ],
                extend: vec![],
            }),
        );

        test_serialize_deserialize(
            r"---
type: Batch
timelimit: 2s
match: Lines

cases: []

extend:
  - type: Text
    path: ./a
    in: /in/*.txt
    out: /out/*.txt
",
            &TestSuite::Batch(BatchTestSuite {
                timelimit: Some(Duration::from_secs(2)),
                r#match: Match::Lines,
                cases: vec![],
                extend: vec![Additional::Text {
                    path: "./a".into(),
                    r#in: "/in/*.txt".into(),
                    out: "/out/*.txt".into(),
                    timelimit: None,
                    r#match: None,
                }],
            }),
        );
    }

    #[test]
    fn atcoder_abc163_a() {
        test_serialize_deserialize(
            r"---
type: Batch
timelimit: 2s
match:
  Float:
    relative_error: 0.01
    absolute_error: 0.01

cases:
  - name: Sample 1
    in: |
      1
    out: |
      6.28318530717958623200
  - name: Sample 2
    in: |
      73
    out: |
      458.67252742410977361942

extend: []
",
            &TestSuite::Batch(BatchTestSuite {
                timelimit: Some(Duration::from_secs(2)),
                r#match: Match::Float {
                    relative_error: Some(PositiveFinite(0.01)),
                    absolute_error: Some(PositiveFinite(0.01)),
                },
                cases: vec![
                    PartialBatchTestCase {
                        name: Some("Sample 1".to_owned()),
                        r#in: "1\n".into(),
                        out: Some("6.28318530717958623200\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                    PartialBatchTestCase {
                        name: Some("Sample 2".to_owned()),
                        r#in: "73\n".into(),
                        out: Some("458.67252742410977361942\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                ],
                extend: vec![],
            }),
        );
    }

    #[test]
    fn atcoder_arc071_c() {
        test_serialize_deserialize(
            r#"---
type: Batch
timelimit: 2s
match: Lines

cases:
  - name: Sample 1
    in: |
      3
      cbaa
      daacc
      acacac
    out: |
      aac
  - name: Sample 2
    in: |
      3
      a
      aa
      b
    out: "\n"

extend: []
"#,
            &TestSuite::Batch(BatchTestSuite {
                timelimit: Some(Duration::from_secs(2)),
                r#match: Match::Lines,
                cases: vec![
                    PartialBatchTestCase {
                        name: Some("Sample 1".to_owned()),
                        r#in: "3\ncbaa\ndaacc\nacacac\n".into(),
                        out: Some("aac\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                    PartialBatchTestCase {
                        name: Some("Sample 2".to_owned()),
                        r#in: "3\na\naa\nb\n".into(),
                        out: Some("\n".into()),
                        timelimit: None,
                        r#match: None,
                    },
                ],
                extend: vec![],
            }),
        );
    }

    fn test_serialize_deserialize(yaml: &str, expected: &TestSuite) {
        let actual = serde_saphyr::from_str::<TestSuite>(yaml).unwrap();
        assert_eq!(*expected, actual);
        assert_str_eq!(yaml, actual.to_yaml_pretty());
    }

    #[test]
    fn expected_output_accepts() {
        assert!(DeterministicExpectedOutput::Pass.accepts("ミ゙"));

        assert!(
            DeterministicExpectedOutput::Exact {
                text: "1 2\n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            !DeterministicExpectedOutput::Exact {
                text: "1  2\n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            !DeterministicExpectedOutput::Exact {
                text: "1 2\n".into()
            }
            .accepts("1\n2\n")
        );

        assert!(DeterministicExpectedOutput::SplitWhitespace { text: "".into() }.accepts(""));

        assert!(DeterministicExpectedOutput::SplitWhitespace { text: "\n".into() }.accepts(""));

        assert!(DeterministicExpectedOutput::SplitWhitespace { text: "".into() }.accepts("\n"));

        assert!(
            DeterministicExpectedOutput::SplitWhitespace {
                text: "1 2\n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            DeterministicExpectedOutput::SplitWhitespace { text: "1 2".into() }.accepts("1 2\n")
        );

        assert!(
            DeterministicExpectedOutput::SplitWhitespace {
                text: " 1    2 \n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            DeterministicExpectedOutput::Lines {
                text: "1 2\n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            !DeterministicExpectedOutput::Lines {
                text: "1  2\n".into()
            }
            .accepts("1 2\n")
        );

        assert!(
            !DeterministicExpectedOutput::Lines {
                text: "1 2\n".into()
            }
            .accepts("1\n2\n")
        );

        assert!(
            DeterministicExpectedOutput::Float {
                text: "10000.0\n".into(),
                relative_error: Some(PositiveFinite(0.01)),
                absolute_error: None,
            }
            .accepts("10001.0\n")
        );

        assert!(
            !DeterministicExpectedOutput::Float {
                text: "10000.0\n".into(),
                relative_error: Some(PositiveFinite(0.01)),
                absolute_error: None,
            }
            .accepts("0\n")
        );
    }
}
