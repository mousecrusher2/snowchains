//! Clients, operations, and data types for interacting with competitive programming platforms.

macro_rules! lazy_url {
    ($url:literal $(,)?) => {
        ::std::sync::LazyLock::new(|| ::url::Url::parse($url).unwrap())
    };
}

macro_rules! static_url {
    ($url:literal $(,)?) => {{
        static URL: ::std::sync::LazyLock<::url::Url> = lazy_url!($url);
        &*URL
    }};
}

macro_rules! lazy_selector {
    ($selectors:literal $(,)?) => {
        ::std::sync::LazyLock::new(|| ::scraper::Selector::parse($selectors).unwrap())
    };
}

macro_rules! static_selector {
    ($selectors:literal $(,)?) => {{
        static SELECTOR: ::std::sync::LazyLock<::scraper::Selector> = lazy_selector!($selectors);
        &*SELECTOR
    }};
}

macro_rules! lazy_regex {
    ($regex:literal $(,)?) => {
        ::std::sync::LazyLock::new(|| ::regex::Regex::new($regex).unwrap())
    };
}

macro_rules! static_regex {
    ($regex:literal $(,)?) => {{
        static REGEX: ::std::sync::LazyLock<::regex::Regex> = lazy_regex!($regex);
        &*REGEX
    }};
}

macro_rules! url {
    ($fmt:literal $(, $expr:expr)* $(,)*) => {
        // `self::BASE_URL` is defined in each module.

        self::BASE_URL.join(&format!(
            $fmt,
            $(
                ::percent_encoding::utf8_percent_encode(
                    &$expr.to_string(),
                    ::percent_encoding::NON_ALPHANUMERIC
                ),
            )*
        )).unwrap()
    };
}

mod atcoder;
mod codeforces;
mod yukicoder;

pub use crate::web::{
    atcoder::{
        Atcoder, AtcoderParticipateTarget, AtcoderRetrieveSubmissionSummariesOutcome,
        AtcoderRetrieveSubmissionSummariesTarget, AtcoderWatchSubmissionsTarget,
        contest_id_from_url as atcoder_contest_id,
    },
    codeforces::{
        Codeforces, CodeforcesLoginCredentials, CodeforcesParticipateCredentials,
        CodeforcesParticipateTarget, CodeforcesRetrieveSampleTestCasesCredentials,
        CodeforcesSubmitCredentials, contest_id_from_url as codeforces_contest_id,
    },
    yukicoder::{
        Yukicoder, YukicoderRetrieveFullTestCasesCredentials, YukicoderRetrieveTestCasesTargets,
        YukicoderSubmitCredentials, YukicoderSubmitTarget,
    },
};

use crate::testsuite::TestSuite;
use anyhow::{Context as _, anyhow, bail};
use cookie_store::CookieStore;
use derive_more::{Display, From};
use easy_ext::ext;
use futures_util::StreamExt as _;
use indexmap::IndexMap;
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use itertools::Itertools as _;
use reqwest::{Method, StatusCode, header, redirect::Policy};
use scraper::Html;
use serde::{Deserialize, Serialize, Serializer};
use std::{
    any,
    borrow::Borrow,
    cell::RefCell,
    collections::BTreeSet,
    fmt,
    fs::File,
    hash::Hash,
    io::{self, BufReader, Seek as _, SeekFrom},
    marker::PhantomData,
    ops::{Deref, RangeFull, RangeInclusive},
    path::{Path, PathBuf},
    str,
    sync::Mutex,
    time::Duration,
};
use strum::EnumString;
use termcolor::Ansi;
use tokio::runtime::Runtime;
use unicode_width::UnicodeWidthStr as _;
use url::Url;

/// Competitive programming platform and its operation-specific target, credential, and storage
/// types.
pub trait Platform: Sized {
    /// Cookie storage passed to operations on this platform (e.g. [`CookieStorage`] or `()`).
    type CookieStorage;
    /// Credentials required by [`Login`].
    type LoginCredentials;
    /// Target contest specification for [`Participate`].
    type ParticipateTarget;
    /// Credentials required by [`Participate`].
    type ParticipateCredentials;
    /// Target problem or contest specification for [`RetrieveTestCases`].
    type RetrieveTestCasesTargets;
    /// Credentials required by [`RetrieveTestCases`] when fetching sample test cases.
    type RetrieveTestCasesCredentials;
    /// Credentials required by [`RetrieveFullTestCases`] when fetching full test cases.
    type RetrieveFullTestCasesCredentials;
    /// Target contest specification for [`RetrieveSubmissionSummaries`].
    type RetrieveSubmissionSummariesTarget;
    /// Credentials required by [`RetrieveSubmissionSummaries`].
    type RetrieveSubmissionSummariesCredentials;
    /// Target contest specification for [`WatchSubmissions`].
    type WatchSubmissionsTarget;
    /// Credentials required by [`WatchSubmissions`].
    type WatchSubmissionsCredentials;
    /// Target problem specification for [`Submit`].
    type SubmitTarget;
    /// Credentials required by [`Submit`].
    type SubmitCredentials;
}

/// Identifier for a supported competitive programming platform.
#[derive(
    EnumString,
    Debug,
    strum::Display,
    Copy,
    Clone,
    Ord,
    PartialOrd,
    Eq,
    PartialEq,
    Hash,
    Deserialize,
    Serialize,
)]
#[strum(serialize_all = "lowercase")]
#[serde(rename_all = "PascalCase")]
pub enum PlatformKind {
    /// `atcoder.jp` ([`Atcoder`]).
    Atcoder,
    /// Codeforces ([`Codeforces`]).
    Codeforces,
    /// yukicoder ([`Yukicoder`]).
    Yukicoder,
}

impl PlatformKind {
    /// Lowercase/kebab-case names of all [`PlatformKind`] variants.
    pub const KEBAB_CASE_VARIANTS: &'static [&'static str] =
        &["atcoder", "codeforces", "yukicoder"];

    /// Infers the platform from the domain of `url`.
    ///
    /// # Errors
    ///
    /// Returns an error if `url` does not belong to any of the supported platforms.
    pub fn from_url(url: &Url) -> anyhow::Result<Self> {
        match url.domain() {
            Some("atcoder.jp") => Ok(Self::Atcoder),
            Some("codeforces.com") => Ok(Self::Codeforces),
            Some("yukicoder.me") => Ok(Self::Yukicoder),
            Some(_) => bail!("unknown domain: {url}"),
            None => bail!("missing domain: {url}"),
        }
    }

    /// Returns the lowercase/kebab-case string representation of this platform.
    #[must_use]
    pub fn to_kebab_case_str(self) -> &'static str {
        match self {
            Self::Atcoder => "atcoder",
            Self::Codeforces => "codeforces",
            Self::Yukicoder => "yukicoder",
        }
    }
}

/// Execution of a platform operation `A` (such as [`RetrieveTestCases`] or [`Submit`]).
pub trait Exec<A>: Platform {
    /// Output produced when the operation succeeds.
    type Output;
    /// Executes the operation described by `args`.
    ///
    /// # Errors
    ///
    /// Returns an error if the operation fails, e.g. on a network error or an
    /// unexpected response.
    fn exec(args: A) -> anyhow::Result<Self::Output>;
}

/// Arguments for logging in to a platform `P`.
pub struct Login<P: Platform, S: Shell> {
    /// Authentication credentials for the platform.
    pub credentials: P::LoginCredentials,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for warnings and HTTP request/response callbacks.
    pub shell: S,
}

/// Result of a [`Login`] operation.
#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash, Deserialize, Serialize)]
pub enum LoginOutcome {
    /// Logged in using the supplied credentials.
    Success,
    /// Existing session cookies were already authenticated.
    AlreadyLoggedIn,
}

/// Arguments for registering participation in a contest on platform `P`.
pub struct Participate<P: Platform, S: Shell> {
    /// Contest to register for.
    pub target: P::ParticipateTarget,
    /// Credentials required to register.
    pub credentials: P::ParticipateCredentials,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for warnings and HTTP request/response callbacks.
    pub shell: S,
}

/// Result of a [`Participate`] operation.
#[derive(Debug, Clone, Copy, From, Serialize)]
pub enum ParticipateOutcome {
    /// Registered for the contest.
    Success,
    /// User was already registered for the contest.
    AlreadyParticipated,
    /// Contest has already finished, so registration was not required.
    ContestIsFinished,
}

/// Arguments for retrieving sample (and optionally full) test cases from platform `P`.
pub struct RetrieveTestCases<P: Platform, S: Shell> {
    /// Problems or contests whose test cases should be retrieved.
    pub targets: P::RetrieveTestCasesTargets,
    /// Credentials used when retrieving sample test cases.
    pub credentials: P::RetrieveTestCasesCredentials,
    /// When `Some`, requests full/system test cases in addition to samples (where supported).
    pub full: Option<RetrieveFullTestCases<P>>,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for progress bars, warnings, and HTTP request/response callbacks.
    pub shell: S,
}

/// Options for retrieving full/system test cases alongside [`RetrieveTestCases`].
pub struct RetrieveFullTestCases<P: Platform> {
    /// Credentials authorizing access to full test case files.
    pub credentials: P::RetrieveFullTestCasesCredentials,
}

/// Retrieved problem metadata and test suites returned by [`RetrieveTestCases`].
#[non_exhaustive]
#[derive(Debug, Serialize)]
pub struct RetrieveTestCasesOutcome {
    /// Retrieved problems in contest or request order.
    pub problems: Vec<RetrieveTestCasesOutcomeProblem>,
}

/// Metadata, extracted test suite, and downloaded test case files for a single problem.
#[non_exhaustive]
#[derive(Debug, Serialize)]
pub struct RetrieveTestCasesOutcomeProblem {
    /// Contest the problem belongs to, if retrieved in a contest context.
    pub contest: Option<RetrieveTestCasesOutcomeProblemContest>,
    /// Problem index within the contest (e.g. `"A"`) or standalone problem number.
    pub index: String,
    /// Canonical URL of the problem statement page.
    pub url: Url,
    /// Platform-internal problem identifier, if applicable.
    pub screen_name: Option<String>,
    /// Human-readable title of the problem.
    pub display_name: String,
    /// Extracted sample test suite and judging settings.
    pub test_suite: TestSuite,
    /// Downloaded full test case files keyed by file name (populated when
    /// [`RetrieveTestCases::full`] is used).
    pub text_files: IndexMap<String, RetrieveTestCasesOutcomeProblemTextFiles>,
}

/// Metadata for the contest associated with a [`RetrieveTestCasesOutcomeProblem`].
#[non_exhaustive]
#[derive(Debug, Clone, Serialize)]
pub struct RetrieveTestCasesOutcomeProblemContest {
    /// Contest identifier used in URLs and commands (e.g. `"abc162"`).
    pub id: String,
    /// Human-readable contest title.
    pub display_name: String,
    /// URL of the contest top page.
    pub url: Url,
    /// URL of the current user's submissions page for this contest.
    pub submissions_url: Url,
}

/// Arguments for fetching the user's submission summaries on platform `P`.
pub struct RetrieveSubmissionSummaries<P: Platform, S: Shell> {
    /// Target contest whose submissions should be listed.
    pub target: P::RetrieveSubmissionSummariesTarget,
    /// Credentials required to view submissions.
    pub credentials: P::RetrieveSubmissionSummariesCredentials,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for warnings and HTTP request/response callbacks.
    pub shell: S,
}

/// Input and optional expected output file contents for a single full test case.
#[derive(Debug, Serialize)]
pub struct RetrieveTestCasesOutcomeProblemTextFiles {
    /// Contents of the input file.
    pub r#in: String,
    /// Contents of the expected output file, if present.
    pub out: Option<String>,
}

/// Arguments for displaying and live-polling the user's submissions on platform `P`.
#[derive(Debug, Serialize)]
pub struct WatchSubmissions<P: Platform, S: Shell> {
    /// Target contest whose submissions should be watched.
    pub target: P::WatchSubmissionsTarget,
    /// Credentials required to view submissions.
    pub credentials: P::WatchSubmissionsCredentials,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for progress bars, ANSI output, and HTTP request/response callbacks.
    pub shell: S,
}

struct AnsiColored(Vec<u8>);

impl AnsiColored {
    fn new(f: impl FnOnce(&mut Ansi<Vec<u8>>) -> io::Result<()>) -> io::Result<Self> {
        let mut wtr = Ansi::new(vec![]);
        f(&mut wtr)?;
        Ok(Self(wtr.into_inner()))
    }

    fn get(&self) -> &[u8] {
        &self.0
    }
}

/// Arguments for submitting solution source code to a problem on platform `P`.
#[derive(Debug)]
pub struct Submit<P: Platform, S: Shell> {
    /// Problem to submit to.
    pub target: P::SubmitTarget,
    /// Credentials required to submit.
    pub credentials: P::SubmitCredentials,
    /// Platform-specific language or compiler identifier.
    pub language_id: String,
    /// Solution source code to submit.
    pub code: String,
    /// Whether to poll and display submission progress after submitting (where supported).
    pub watch_submission: bool,
    /// Storage used to read and persist session cookies.
    pub cookie_storage: P::CookieStorage,
    /// Optional per-request HTTP timeout.
    pub timeout: Option<Duration>,
    /// Shell receiver for progress bars, warnings, and HTTP request/response callbacks.
    pub shell: S,
}

/// Metadata returned after a successful [`Submit`] operation.
#[non_exhaustive]
#[derive(Debug, Serialize)]
pub struct SubmitOutcome {
    /// Platform-internal problem identifier, if available.
    pub problem_screen_name: Option<String>,
    /// URL of the newly created submission's detail page.
    pub submission_url: Url,
    /// URL of the user's submissions list page.
    pub submissions_url: Url,
}

/// Selection of one or more problems on platforms where problems are organized into contests.
#[derive(Debug, Clone, Ord, Eq, PartialOrd, PartialEq)]
pub enum ProblemsInContest {
    /// Problems identified by a contest ID and an optional filter of problem indexes.
    Indexes {
        /// Contest identifier.
        contest: String,
        /// Case-insensitive problem indexes to include, or `None` for all problems in the contest.
        problems: Option<BTreeSet<String>>,
    },
    /// Problems identified directly by their statement URLs.
    Urls {
        /// Problem URLs to retrieve.
        urls: BTreeSet<Url>,
    },
}

/// Specification of a single problem within a contest.
#[derive(Debug, Clone, Ord, Eq, PartialOrd, PartialEq)]
pub enum ProblemInContest {
    /// Problem identified by contest ID and problem index.
    Index {
        /// Contest identifier.
        contest: String,
        /// Case-insensitive problem index within the contest (e.g. `"A"`).
        problem: String,
    },
    /// Problem identified directly by its statement URL.
    Url {
        /// Problem URL.
        url: Url,
    },
}

/// Persistent HTTP cookie store backed by an update callback.
pub struct CookieStorage {
    cookie_store: CookieStore,
    #[expect(clippy::type_complexity)]
    on_update: Box<dyn Fn(&CookieStore) -> anyhow::Result<()>>,
}

impl CookieStorage {
    /// Loads cookies from the JSON Lines file at `path` (if it exists) and persists subsequent
    /// cookie updates back to that file.
    ///
    /// # Errors
    ///
    /// Returns an error if the existing cookie file cannot be loaded.
    pub fn with_jsonl<P: AsRef<Path>>(path: P) -> anyhow::Result<Self> {
        #[derive(Debug)]
        struct LazyLockedFile {
            path: PathBuf,
            file: Mutex<Option<File>>,
        }

        impl LazyLockedFile {
            fn new(path: &Path) -> Self {
                Self {
                    path: path.to_owned(),
                    file: Mutex::new(None),
                }
            }

            fn overwrite(
                &self,
                f: impl FnOnce(&mut File) -> anyhow::Result<()>,
            ) -> anyhow::Result<()> {
                let Self { path, file } = self;

                let mut file = file.lock().unwrap();

                let new_file = if file.is_none() {
                    if let Some(parent) = path.parent()
                        && !parent.exists()
                    {
                        std::fs::create_dir_all(parent)
                            .with_context(|| format!("Could not create `{}`", parent.display()))?;
                    }

                    let new_file = File::create(path)
                        .with_context(|| format!("Could not open `{}`", path.display()))?;

                    new_file
                        .try_lock()
                        .with_context(|| format!("Could not lock `{}`", path.display()))?;

                    Some(new_file)
                } else {
                    None
                };

                let file = file.get_or_insert_with(|| new_file.unwrap());

                file.seek(SeekFrom::Start(0))
                    .and_then(|_| file.set_len(0))
                    .map_err(Into::into)
                    .and_then(|()| f(file))
                    .and_then(|()| file.sync_data().map_err(Into::into))
                    .with_context(|| format!("Could not write `{}`", path.display()))
            }
        }

        let path = path.as_ref();

        // Keep the legacy JSON Lines format so that existing cookie files remain loadable.
        #[expect(deprecated)]
        let cookie_store = if path.exists() {
            File::open(path)
                .map_err(anyhow::Error::from)
                .and_then(|h| CookieStore::load_json(BufReader::new(h)).map_err(|e| anyhow!("{e}")))
                .with_context(|| format!("Could not load cookies from `{}`", path.display()))?
        } else {
            CookieStore::default()
        };

        let file = LazyLockedFile::new(path);

        let on_update = Box::new(move |cookie_store: &CookieStore| -> _ {
            file.overwrite(|file| {
                #[expect(deprecated)]
                cookie_store.save_json(file).map_err(|e| anyhow!("{e}"))?;
                Ok(())
            })
        });

        Ok(Self {
            cookie_store,
            on_update,
        })
    }
}

/// Hooks for reporting progress bars, terminal output, warnings, and HTTP traffic during web
/// operations.
pub trait Shell {
    /// Returns the [`ProgressDrawTarget`] used for progress bars (hidden by default).
    fn progress_draw_target(&self) -> ProgressDrawTarget {
        ProgressDrawTarget::hidden()
    }

    /// Writes pre-formatted ANSI-colored bytes to the user interface.
    ///
    /// # Errors
    ///
    /// An implementation may return an error if it fails to output. The error aborts
    /// the operation in progress.
    fn print_ansi(&mut self, _message: &[u8]) -> io::Result<()> {
        Ok(())
    }

    /// Emits a warning message.
    ///
    /// # Errors
    ///
    /// An implementation may return an error if it fails to output. The error aborts
    /// the operation in progress.
    fn warn<T: fmt::Display>(&mut self, _message: T) -> io::Result<()> {
        Ok(())
    }

    /// Called immediately before sending an HTTP request.
    ///
    /// # Errors
    ///
    /// An implementation may return an error if it fails to output. The error aborts
    /// the operation in progress.
    fn on_request(&mut self, _request: &reqwest::blocking::Request) -> io::Result<()> {
        Ok(())
    }

    /// Called immediately after receiving an HTTP response.
    ///
    /// # Errors
    ///
    /// An implementation may return an error if it fails to output. The error aborts
    /// the operation in progress.
    fn on_response(
        &mut self,
        _response: &reqwest::blocking::Response,
        _status_code_color: StatusCodeColor,
    ) -> io::Result<()> {
        Ok(())
    }
}

impl<S: Shell> Shell for &'_ mut S {
    fn progress_draw_target(&self) -> ProgressDrawTarget {
        (**self).progress_draw_target()
    }

    fn print_ansi(&mut self, message: &[u8]) -> io::Result<()> {
        (**self).print_ansi(message)
    }

    fn warn<T: fmt::Display>(&mut self, message: T) -> io::Result<()> {
        (**self).warn(message)
    }

    fn on_request(&mut self, request: &reqwest::blocking::Request) -> io::Result<()> {
        (**self).on_request(request)
    }

    fn on_response(
        &mut self,
        response: &reqwest::blocking::Response,
        status_code_color: StatusCodeColor,
    ) -> io::Result<()> {
        (**self).on_response(response, status_code_color)
    }
}

impl<S: Shell> Shell for RefCell<S> {
    fn progress_draw_target(&self) -> ProgressDrawTarget {
        self.borrow().progress_draw_target()
    }

    fn print_ansi(&mut self, message: &[u8]) -> io::Result<()> {
        self.borrow_mut().print_ansi(message)
    }

    fn warn<T: fmt::Display>(&mut self, message: T) -> io::Result<()> {
        self.borrow_mut().warn(message)
    }

    fn on_request(&mut self, request: &reqwest::blocking::Request) -> io::Result<()> {
        self.borrow_mut().on_request(request)
    }

    fn on_response(
        &mut self,
        response: &reqwest::blocking::Response,
        status_code_color: StatusCodeColor,
    ) -> io::Result<()> {
        self.borrow_mut().on_response(response, status_code_color)
    }
}

impl<S: Shell> Shell for &'_ RefCell<S> {
    fn progress_draw_target(&self) -> ProgressDrawTarget {
        (*self).borrow().progress_draw_target()
    }

    fn print_ansi(&mut self, message: &[u8]) -> io::Result<()> {
        (*self).borrow_mut().print_ansi(message)
    }

    fn warn<T: fmt::Display>(&mut self, message: T) -> io::Result<()> {
        (*self).borrow_mut().warn(message)
    }

    fn on_request(&mut self, request: &reqwest::blocking::Request) -> io::Result<()> {
        (*self).borrow_mut().on_request(request)
    }

    fn on_response(
        &mut self,
        response: &reqwest::blocking::Response,
        status_code_color: StatusCodeColor,
    ) -> io::Result<()> {
        (*self)
            .borrow_mut()
            .on_response(response, status_code_color)
    }
}

/// Severity classification for an HTTP response status code passed to [`Shell::on_response`].
#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq)]
pub enum StatusCodeColor {
    /// Expected success status for the operation.
    Ok,
    /// Non-fatal or recoverable status.
    Warn,
    /// Unexpected or failing status.
    Error,
    /// Status code with no explicit classification configured.
    Unknown,
}

struct Session<S> {
    async_client: reqwest::Client,
    blocking_client: reqwest::blocking::Client,
    cookie_storage: Option<CookieStorage>,
    shell: S,
}

impl<S: Shell> Session<S> {
    fn new(
        timeout: Option<Duration>,
        cookie_storage: Option<CookieStorage>,
        shell: S,
    ) -> anyhow::Result<Self> {
        macro_rules! client(($builder:path) => {{
            let client = $builder()
                .user_agent(USER_AGENT)
                .cookie_store(false)
                .redirect(Policy::none());

            if let Some(timeout) = timeout {
                client.timeout(timeout).build()
            } else {
                client.build()
            }
        }});

        static USER_AGENT: &str = "snowchains <https://github.com/qryxip/snowchains>";

        trait DummyMethod: Sized {
            fn cookie_store(self, _: bool) -> Self {
                self
            }
        }

        impl DummyMethod for reqwest::ClientBuilder {}

        impl DummyMethod for reqwest::blocking::ClientBuilder {}

        let async_client = client!(reqwest::ClientBuilder::new)?;
        let blocking_client = client!(reqwest::blocking::ClientBuilder::new)?;

        Ok(Self {
            async_client,
            blocking_client,
            cookie_storage,
            shell,
        })
    }
}

trait SessionMut: Sized {
    type Shell: Shell;

    fn async_client(&self) -> &reqwest::Client;

    fn shell(&mut self) -> &mut Self::Shell;

    fn cookie_store(&self) -> Option<&CookieStore>;

    fn request(&mut self, method: Method, url: Url) -> SessionRequestBuilder<'_, Self::Shell>;

    fn cookie_header(&self, url: &Url) -> String {
        self.cookie_store()
            .into_iter()
            .flat_map(|c| c.get_request_values(url))
            .map(|(name, value)| format!("{name}={value}"))
            .join("; ")
    }

    fn get(&mut self, url: Url) -> SessionRequestBuilder<'_, Self::Shell> {
        self.request(Method::GET, url)
    }

    fn post(&mut self, url: Url) -> SessionRequestBuilder<'_, Self::Shell> {
        self.request(Method::POST, url)
    }
}

impl<S: Shell> SessionMut for Session<S> {
    type Shell = S;

    fn async_client(&self) -> &reqwest::Client {
        &self.async_client
    }

    fn shell(&mut self) -> &mut S {
        &mut self.shell
    }

    fn cookie_store(&self) -> Option<&CookieStore> {
        self.cookie_storage
            .as_ref()
            .map(|CookieStorage { cookie_store, .. }| cookie_store)
    }

    fn request(&mut self, method: Method, url: Url) -> SessionRequestBuilder<'_, S> {
        SessionRequestBuilder {
            inner: self.blocking_client.request(method, url.clone()),
            url,
            redirects: 0,
            colorize_status_code: Box::new(|_| StatusCodeColor::Unknown),
            sess: self,
        }
    }
}

impl<S: SessionMut> SessionMut for &'_ mut S {
    type Shell = S::Shell;

    fn async_client(&self) -> &reqwest::Client {
        (**self).async_client()
    }

    fn shell(&mut self) -> &mut S::Shell {
        (**self).shell()
    }

    fn cookie_store(&self) -> Option<&CookieStore> {
        (**self).cookie_store()
    }

    fn request(&mut self, method: Method, url: Url) -> SessionRequestBuilder<'_, S::Shell> {
        (**self).request(method, url)
    }
}

struct SessionRequestBuilder<'a, S> {
    inner: reqwest::blocking::RequestBuilder,
    url: Url,
    redirects: usize,
    colorize_status_code: Box<dyn FnOnce(StatusCode) -> StatusCodeColor>,
    sess: &'a mut Session<S>,
}

impl<S: Shell> SessionRequestBuilder<'_, S> {
    fn bearer_auth<T>(self, token: T) -> Self
    where
        T: fmt::Display,
    {
        Self {
            inner: self.inner.bearer_auth(token),
            ..self
        }
    }

    fn form<T: Serialize + ?Sized>(self, form: &T) -> Self {
        Self {
            inner: self.inner.form(form),
            ..self
        }
    }

    fn colorize_status_code(
        self,
        ok: impl StatusCodeRange,
        warn: impl StatusCodeRange,
        error: impl StatusCodeRange,
    ) -> Self {
        Self {
            colorize_status_code: Box::new(move |status| -> _ {
                if ok.contains(status) {
                    StatusCodeColor::Ok
                } else if warn.contains(status) {
                    StatusCodeColor::Warn
                } else if error.contains(status) {
                    StatusCodeColor::Error
                } else {
                    StatusCodeColor::Unknown
                }
            }),
            ..self
        }
    }

    fn send(self) -> anyhow::Result<reqwest::blocking::Response> {
        let Self {
            mut inner,
            url,
            redirects,
            colorize_status_code,
            sess,
        } = self;

        if redirects > 0 {
            todo!();
        }

        let cookie_header = sess.cookie_header(&url);
        if !cookie_header.is_empty() {
            inner = inner.header(header::COOKIE, cookie_header);
        }

        let req = inner.build()?;
        sess.shell.on_request(&req)?;

        let res = sess.blocking_client.execute(req)?;
        sess.shell
            .on_response(&res, colorize_status_code(res.status()))?;

        if let Some(CookieStorage {
            cookie_store,
            on_update,
        }) = &mut sess.cookie_storage
        {
            for set_cookie in res.headers().get_all(header::SET_COOKIE) {
                let set_cookie =
                    str::from_utf8(set_cookie.as_bytes()).map_err(|e| anyhow!("{e}: {url}"))?;
                let cookie = cookie_store::Cookie::parse(set_cookie, &url)?.into_owned();
                cookie_store.insert(cookie, &url)?;
            }

            if res.headers().contains_key(header::SET_COOKIE) {
                (on_update)(cookie_store)?;
            }
        }

        Ok(res)
    }
}

trait StatusCodeRange: 'static {
    fn contains(&self, status: StatusCode) -> bool;
}

impl StatusCodeRange for () {
    fn contains(&self, _: StatusCode) -> bool {
        false
    }
}

impl StatusCodeRange for RangeInclusive<u16> {
    fn contains(&self, status: StatusCode) -> bool {
        self.contains(&status.as_u16())
    }
}

impl StatusCodeRange for RangeFull {
    fn contains(&self, _: StatusCode) -> bool {
        true
    }
}

impl StatusCodeRange for &'static [u16; 1] {
    fn contains(&self, status: StatusCode) -> bool {
        <[_]>::contains(*self, &status.as_u16())
    }
}

impl StatusCodeRange for &'static [u16; 2] {
    fn contains(&self, status: StatusCode) -> bool {
        <[_]>::contains(*self, &status.as_u16())
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Display)]
#[display("{}", inner)]
struct CaseConverted<C> {
    inner: String,
    phantom: PhantomData<fn() -> C>,
}

impl<C: CaseConvertion> CaseConverted<C> {
    fn new<S: AsRef<str>>(s: S) -> Self {
        Self {
            inner: C::CONVERT(s.as_ref()),
            phantom: PhantomData,
        }
    }
}

impl<C> fmt::Debug for CaseConverted<C> {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.debug_tuple(&format!(
            "CaseConverted::<{}>",
            any::type_name::<C>().split("::").last().unwrap_or_default(),
        ))
        .field(&self.inner)
        .finish()
    }
}

impl<C> Deref for CaseConverted<C> {
    type Target = str;

    fn deref(&self) -> &str {
        &self.inner
    }
}

impl<C> Borrow<str> for CaseConverted<C> {
    fn borrow(&self) -> &str {
        &self.inner
    }
}

impl<C> From<CaseConverted<C>> for String {
    fn from(from: CaseConverted<C>) -> String {
        from.inner
    }
}

impl<C> Serialize for CaseConverted<C> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.inner.serialize(serializer)
    }
}

trait CaseConvertion: fmt::Debug {
    const CONVERT: fn(&str) -> String;
}

#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash)]
enum LowerCase {}

impl CaseConvertion for LowerCase {
    const CONVERT: fn(&str) -> String = str::to_lowercase;
}

#[ext(ResponseExt)]
impl reqwest::blocking::Response
where
    Self: Sized,
{
    fn location(&self) -> anyhow::Result<&str> {
        self.headers()
            .get(header::LOCATION)
            .with_context(|| "Missing `Location` header")?
            .to_str()
            .with_context(|| "Invalid `Location` header")
    }

    fn location_url(&self) -> anyhow::Result<Url> {
        let mut url = static_url!("https://-").clone();
        url.set_host(self.url().host_str())?;
        url.join(self.location()?).map_err(Into::into)
    }

    fn html(self) -> reqwest::Result<Html> {
        let text = self.text()?;
        Ok(Html::parse_document(&text))
    }

    fn ensure_status(self, statuses: &'static [u16]) -> anyhow::Result<Self> {
        if !statuses.contains(&self.status().as_u16()) {
            bail!("expected {:?}, got {}", statuses, self.status());
        }
        Ok(self)
    }
}

// https://github.com/rust-lang/rust-clippy/issues/5991
fn download_with_progress(
    draw_target: ProgressDrawTarget,
    dl_targets: Vec<(String, reqwest::RequestBuilder)>,
) -> anyhow::Result<Vec<String>> {
    fn progress_style(template: &str) -> ProgressStyle {
        ProgressStyle::default_bar().template(template).unwrap()
    }

    fn align_left(s: &str, n: usize) -> String {
        let spaces = n.saturating_sub(s.width());
        s.chars().chain(itertools::repeat_n(' ', spaces)).collect()
    }

    let rt = Runtime::new()?;
    let mp = MultiProgress::with_draw_target(draw_target);
    let name_width = dl_targets.iter().map(|(s, _)| s.width()).max().unwrap_or(0);

    let handles = dl_targets
        .into_iter()
        .map(|(name, req)| {
            let pb = mp.add(ProgressBar::new(0));
            pb.set_style(progress_style("{prefix:.bold} Waiting..."));
            pb.set_prefix(align_left(&name, name_width));

            rt.spawn(async move {
                let res = req.send().await?;

                tokio::task::block_in_place(|| {
                    if let Some(content_len) = res.content_length() {
                        pb.set_length(content_len);
                    }

                    pb.set_style(progress_style(
                        "{prefix:.bold} {bytes:11} {bytes_per_sec:13} {elapsed_precise} {bar} \
                         {percent}%",
                    ));
                });

                let mut content = vec![];
                let mut stream = res.bytes_stream();

                while let Some(chunk) = stream.next().await {
                    let chunk = chunk?;

                    content.extend_from_slice(chunk.as_ref());

                    tokio::task::block_in_place(|| {
                        pb.inc(chunk.len().try_into().unwrap_or(u64::MAX));
                    });
                }

                tokio::task::block_in_place(|| pb.abandon());

                reqwest::Result::Ok(content)
            })
        })
        .collect::<Vec<_>>();

    // wait for every download (= every bar finished), as `MultiProgress::join` did
    rt.block_on(futures_util::future::join_all(handles))
        .into_iter()
        .map(|result| String::from_utf8(result??).with_context(|| "Invalid UTF-8 content"))
        .collect()
}
