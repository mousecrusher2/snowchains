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
        Atcoder, AtcoderRetrieveSubmissionSummariesOutcome,
        contest_id_from_url as atcoder_contest_id,
    },
    codeforces::{
        Codeforces, CodeforcesSubmitCredentials, contest_id_from_url as codeforces_contest_id,
    },
    yukicoder::{Yukicoder, YukicoderRetrieveTestCasesTargets, YukicoderSubmitTarget},
};

use crate::{align_left, testsuite::TestSuite};
use anyhow::{Context as _, anyhow, bail};
use cookie_store::CookieStore;
use derive_more::{Display, From};
use easy_ext::ext;
use futures_util::StreamExt as _;
use indexmap::IndexMap;
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use itertools::Itertools as _;
use reqwest::{Method, StatusCode, header, redirect::Policy};
use scraper::{ElementRef, Html, Node};
use serde::{Deserialize, Serialize, Serializer};
use std::{
    any,
    borrow::Borrow,
    cell::RefCell,
    collections::BTreeSet,
    fmt,
    fs::{File, OpenOptions},
    hash::Hash,
    io::{self, BufReader, Seek as _, SeekFrom},
    marker::PhantomData,
    ops::{Deref, RangeFull, RangeInclusive},
    path::{Path, PathBuf},
    str,
    time::Duration,
};
use strum::EnumString;
use termcolor::Ansi;
use tokio::runtime::Runtime;
use unicode_width::UnicodeWidthStr as _;
use url::Url;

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

/// Result of a login operation.
#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash, Deserialize, Serialize)]
pub enum LoginOutcome {
    /// Logged in using the supplied credentials.
    Success,
    /// Existing session cookies were already authenticated.
    AlreadyLoggedIn,
}

/// Result of a contest participation registration operation.
#[derive(Debug, Clone, Copy, From, Serialize)]
pub enum ParticipateOutcome {
    /// Registered for the contest.
    Success,
    /// User was already registered for the contest.
    AlreadyParticipated,
    /// Contest has already finished, so registration was not required.
    ContestIsFinished,
}

/// Retrieved problem metadata and test suites.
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
    /// Downloaded full test case files keyed by file name.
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

/// Input and optional expected output file contents for a single full test case.
#[derive(Debug, Serialize)]
pub struct RetrieveTestCasesOutcomeProblemTextFiles {
    /// Contents of the input file.
    pub r#in: String,
    /// Contents of the expected output file, if present.
    pub out: Option<String>,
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

/// Metadata returned after a successful solution submission.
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

/// Persistent HTTP cookie store backed by a JSON Lines file.
pub struct CookieStorage {
    cookie_store: CookieStore,
    path: PathBuf,
}

impl fmt::Debug for CookieStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieStorage").finish_non_exhaustive()
    }
}

impl CookieStorage {
    /// Loads cookies from the JSON Lines file at `path` (if it exists) and persists subsequent
    /// cookie updates back to that file.
    ///
    /// # Errors
    ///
    /// Returns an error if the existing cookie file cannot be loaded.
    pub fn with_jsonl<P: AsRef<Path>>(path: P) -> anyhow::Result<Self> {
        let path = path.as_ref();

        // Keep the legacy JSON Lines format so that existing cookie files remain loadable.
        #[expect(deprecated)]
        let cookie_store = match File::open(path) {
            Ok(file) => (|| -> anyhow::Result<_> {
                file.lock_shared()?;
                CookieStore::load_json(BufReader::new(file)).map_err(|e| anyhow!("{e}"))
            })()
            .with_context(|| format!("Could not load cookies from `{}`", path.display()))?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => CookieStore::default(),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("Could not load cookies from `{}`", path.display()));
            }
        };

        Ok(Self {
            cookie_store,
            path: path.to_owned(),
        })
    }

    fn apply_cookies(
        &mut self,
        cookies: Vec<cookie_store::Cookie<'static>>,
        url: &Url,
    ) -> anyhow::Result<()> {
        if cookies.is_empty() {
            return Ok(());
        }

        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Could not create `{}`", parent.display()))?;
        }

        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;

            // The file holds session cookies: keep it private to the owner from creation on.
            options.mode(0o600);
        }

        let mut file = options
            .open(&self.path)
            .with_context(|| format!("Could not open `{}`", self.path.display()))?;

        file.lock()
            .with_context(|| format!("Could not lock `{}`", self.path.display()))?;

        // `mode` above applies only to newly created files: tighten existing ones as well.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let mode = file
                .metadata()
                .with_context(|| format!("Could not stat `{}`", self.path.display()))?
                .permissions()
                .mode();

            if mode & 0o077 != 0 {
                file.set_permissions(std::fs::Permissions::from_mode(mode & 0o700))
                    .with_context(|| {
                        format!("Could not set permissions of `{}`", self.path.display())
                    })?;
            }
        }

        #[expect(deprecated)]
        let mut disk_store = if file
            .metadata()
            .with_context(|| format!("Could not stat `{}`", self.path.display()))?
            .len()
            == 0
        {
            CookieStore::default()
        } else {
            CookieStore::load_json(BufReader::new(&mut file))
                .map_err(|e| anyhow!("{e}"))
                .with_context(|| format!("Could not load cookies from `{}`", self.path.display()))?
        };

        for cookie in &cookies {
            insert_cookie(&mut disk_store, cookie.clone(), url)?;
        }

        (|| -> anyhow::Result<()> {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            #[expect(deprecated)]
            disk_store
                .save_json(&mut file)
                .map_err(|e| anyhow!("{e}"))?;
            file.sync_data()?;
            Ok(())
        })()
        .with_context(|| format!("Could not write `{}`", self.path.display()))?;

        for cookie in cookies {
            insert_cookie(&mut self.cookie_store, cookie, url)?;
        }

        Ok(())
    }
}

/// Inserts `cookie` into `store`.
///
/// An already expired cookie removes the stored one. If `store` has no such cookie, as when the
/// in-memory store and the file disagree because another process changed the file, there is
/// nothing to remove and `CookieStore::insert` reports [`CookieError::Expired`]: that is not an
/// error here.
///
/// [`CookieError::Expired`]: cookie_store::CookieError::Expired
fn insert_cookie(
    store: &mut CookieStore,
    cookie: cookie_store::Cookie<'static>,
    url: &Url,
) -> anyhow::Result<()> {
    match store.insert(cookie, url) {
        Ok(_) | Err(cookie_store::CookieError::Expired) => Ok(()),
        Err(err) => Err(err.into()),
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

#[derive(Debug)]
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

        if let Some(cookie_storage) = &mut sess.cookie_storage {
            let cookies = res
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .map(|set_cookie| {
                    let set_cookie =
                        str::from_utf8(set_cookie.as_bytes()).map_err(|e| anyhow!("{e}: {url}"))?;
                    Ok(cookie_store::Cookie::parse(set_cookie, &url)?.into_owned())
                })
                .collect::<anyhow::Result<Vec<_>>>()?;

            cookie_storage.apply_cookies(cookies, &url)?;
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

#[ext(ElementRefExt)]
impl ElementRef<'_> {
    fn fold_text_and_br(&self) -> String {
        self.children().fold(String::new(), |mut ret, node| {
            match node.value() {
                Node::Text(t) => ret += t,
                Node::Element(e) if e.name() == "br" => ret.push('\n'),
                _ => {}
            }
            ret
        })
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

#[cfg(test)]
mod tests {
    use super::CookieStorage;
    use std::{
        fs::{self, OpenOptions},
        sync::mpsc,
        thread,
        time::Duration,
    };
    use url::Url;

    #[test]
    fn cookie_storage_waits_for_lock_and_does_not_truncate_while_locked() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cookies.jsonl");
        let url = Url::parse("https://atcoder.jp")?;

        let mut first = CookieStorage::with_jsonl(&path)?;
        let cookie1 =
            cookie_store::Cookie::parse("REVEL_SESSION=first-token; Max-Age=3600; Path=/", &url)?
                .into_owned();
        first.apply_cookies(vec![cookie1.clone()], &url)?;

        // `first` is still alive, yet a second storage can read and persist to the same file.
        let mut second = CookieStorage::with_jsonl(&path)?;
        let cookie2 =
            cookie_store::Cookie::parse("REVEL_SESSION=second-token; Max-Age=3600; Path=/", &url)?
                .into_owned();
        second.apply_cookies(vec![cookie2], &url)?;

        let saved_len = fs::metadata(&path)?.len();
        assert!(saved_len > 0);
        assert!(fs::read_to_string(&path)?.contains("second-token"));

        // Hold an exclusive lock on the file while another thread attempts to persist `first`.
        let locked = OpenOptions::new().read(true).write(true).open(&path)?;
        locked.lock()?;

        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let res = first.apply_cookies(vec![cookie1], &url);
            done_tx.send(()).unwrap();
            res
        });

        started_rx.recv()?;
        thread::sleep(Duration::from_millis(30));

        // The writer must still be waiting on `lock()` and must not have truncated the file yet.
        assert!(done_rx.try_recv().is_err());
        assert_eq!(locked.metadata()?.len(), saved_len);

        drop(locked);
        writer.join().unwrap()?;

        assert!(fs::read_to_string(&path)?.contains("first-token"));
        Ok(())
    }

    #[test]
    fn cookie_storage_preserves_external_updates_and_applies_deletions() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cookies.jsonl");
        let atcoder_url = Url::parse("https://atcoder.jp")?;
        let cf_url = Url::parse("https://codeforces.com")?;

        // Both instances load the cookie file before either writes.
        let mut atcoder = CookieStorage::with_jsonl(&path)?;
        let mut codeforces = CookieStorage::with_jsonl(&path)?;

        let atcoder_cookie = cookie_store::Cookie::parse(
            "REVEL_SESSION=atcoder-token; Max-Age=3600; Path=/",
            &atcoder_url,
        )?
        .into_owned();
        atcoder.apply_cookies(vec![atcoder_cookie], &atcoder_url)?;

        let cf_cookie =
            cookie_store::Cookie::parse("X-User=cf-token; Max-Age=3600; Path=/", &cf_url)?
                .into_owned();
        codeforces.apply_cookies(vec![cf_cookie], &cf_url)?;

        let saved = fs::read_to_string(&path)?;
        assert!(saved.contains("atcoder-token"));
        assert!(saved.contains("cf-token"));

        // Deleting a cookie via `Max-Age=0` removes only that cookie while keeping others.
        let delete_atcoder =
            cookie_store::Cookie::parse("REVEL_SESSION=; Max-Age=0; Path=/", &atcoder_url)?
                .into_owned();
        atcoder.apply_cookies(vec![delete_atcoder], &atcoder_url)?;

        let saved_after_delete = fs::read_to_string(&path)?;
        assert!(!saved_after_delete.contains("atcoder-token"));
        assert!(saved_after_delete.contains("cf-token"));
        Ok(())
    }

    #[test]
    fn cookie_storage_accepts_deletions_of_cookies_it_or_the_file_lacks() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cookies.jsonl");
        let url = Url::parse("https://atcoder.jp")?;
        let deletion = || -> anyhow::Result<_> {
            Ok(
                cookie_store::Cookie::parse("REVEL_SESSION=; Max-Age=0; Path=/", &url)?
                    .into_owned(),
            )
        };

        // `early` loads the file before the cookie is written to it.
        let mut early = CookieStorage::with_jsonl(&path)?;

        let mut holder = CookieStorage::with_jsonl(&path)?;
        let cookie =
            cookie_store::Cookie::parse("REVEL_SESSION=session-token; Max-Age=3600; Path=/", &url)?
                .into_owned();
        holder.apply_cookies(vec![cookie], &url)?;

        // Only the file has the cookie.
        early.apply_cookies(vec![deletion()?], &url)?;
        assert!(!fs::read_to_string(&path)?.contains("session-token"));

        // Only the in-memory store has the cookie.
        holder.apply_cookies(vec![deletion()?], &url)?;
        assert_eq!(holder.cookie_store.iter_unexpired().count(), 0);

        // Neither has the cookie.
        CookieStorage::with_jsonl(&path)?.apply_cookies(vec![deletion()?], &url)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cookie_storage_keeps_the_file_private() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir()?;
        let url = Url::parse("https://atcoder.jp")?;
        let cookie = || -> anyhow::Result<_> {
            Ok(
                cookie_store::Cookie::parse("REVEL_SESSION=token; Max-Age=3600; Path=/", &url)?
                    .into_owned(),
            )
        };
        let mode = |path: &std::path::Path| -> anyhow::Result<_> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o777)
        };

        let path = dir.path().join("cookies.jsonl");

        // A new file is created private to the owner.
        CookieStorage::with_jsonl(&path)?.apply_cookies(vec![cookie()?], &url)?;
        assert_eq!(mode(&path)?, 0o600);

        // An existing file readable by others is made private on the next write.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        CookieStorage::with_jsonl(&path)?.apply_cookies(vec![cookie()?], &url)?;
        assert_eq!(mode(&path)?, 0o600);
        Ok(())
    }

    #[test]
    fn cookie_storage_debug_redacts_cookies() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut storage = CookieStorage::with_jsonl(dir.path().join("cookies.jsonl"))?;
        let url = Url::parse("https://atcoder.jp")?;
        let cookie =
            cookie_store::Cookie::parse("REVEL_SESSION=super-secret-cookie; Path=/", &url)?
                .into_owned();
        storage.cookie_store.insert(cookie, &url)?;

        let debug_output = format!("{storage:?}");
        assert!(!debug_output.contains("super-secret-cookie"));
        Ok(())
    }
}
