use cookie_store::CookieStore;
use indicatif::ProgressDrawTarget;
use snowchains_core::{
    color_spec,
    web::{
        Atcoder, AtcoderRetrieveLanguagesTarget, CookieStorage, RetrieveLanguages, StatusCodeColor,
    },
};
use std::{
    fmt,
    io::{self, Write as _},
    path::{Path, PathBuf},
};
use structopt::StructOpt;
use termcolor::{BufferedStandardStream, Color, WriteColor as _};

#[derive(StructOpt, Debug)]
struct Opt {
    #[structopt(short, long, value_name("HUMANTIME"))]
    timeout: Option<humantime::Duration>,

    /// Path to a JSON Lines file containing the cookies of a logged-in session
    #[structopt(long, value_name("PATH"))]
    cookies: Option<PathBuf>,

    #[structopt(short, long, requires("problem"))]
    contest: Option<String>,

    #[structopt(short, long, requires("contest"))]
    problem: Option<String>,
}

fn main() -> anyhow::Result<()> {
    let Opt {
        timeout,
        cookies,
        contest,
        problem,
    } = Opt::from_args();

    let outcome = Atcoder::exec(RetrieveLanguages {
        target: AtcoderRetrieveLanguagesTarget {
            contest_and_problem: match (contest, problem) {
                (Some(contest), Some(problem)) => Some((contest, problem)),
                (Some(_), None) | (None, Some(_)) => unreachable!(),
                (None, None) => None,
            },
        },
        credentials: (),
        cookie_storage: cookie_storage(cookies.as_deref())?,
        timeout: timeout.map(Into::into),
        shell: Shell::new(),
    })?;

    dbg!(outcome);

    Ok(())
}

fn cookie_storage(path: Option<&Path>) -> anyhow::Result<CookieStorage> {
    match path {
        Some(path) => CookieStorage::with_jsonl(path),
        None => Ok(CookieStorage {
            cookie_store: CookieStore::default(),
            on_update: Box::new(|_| Ok(())),
        }),
    }
}

struct Shell(BufferedStandardStream);

impl Shell {
    fn new() -> Self {
        Self(BufferedStandardStream::stderr(
            if atty::is(atty::Stream::Stderr) {
                termcolor::ColorChoice::Auto
            } else {
                termcolor::ColorChoice::Never
            },
        ))
    }
}

impl snowchains_core::web::Shell for Shell {
    fn progress_draw_target(&self) -> ProgressDrawTarget {
        if self.0.supports_color() {
            ProgressDrawTarget::stderr()
        } else {
            ProgressDrawTarget::hidden()
        }
    }

    fn print_ansi(&mut self, message: &[u8]) -> io::Result<()> {
        fwdansi::write_ansi(&mut self.0, message)
    }

    fn warn<T: fmt::Display>(&mut self, message: T) -> io::Result<()> {
        self.0.set_color(color_spec!(Bold, Fg(Color::Yellow)))?;
        write!(self.0, "warning:")?;
        self.0.reset()?;

        writeln!(self.0, " {}", message)?;

        self.0.flush()
    }

    fn on_request(&mut self, req: &reqwest::blocking::Request) -> io::Result<()> {
        self.0.set_color(color_spec!(Bold))?;
        write!(self.0, "{}", req.method())?;
        self.0.reset()?;

        write!(self.0, " ")?;

        self.0.set_color(color_spec!(Fg(Color::Cyan)))?;
        write!(self.0, "{}", req.url())?;
        self.0.reset()?;

        write!(self.0, " ... ")?;

        self.0.flush()
    }

    fn on_response(
        &mut self,
        res: &reqwest::blocking::Response,
        status_code_color: StatusCodeColor,
    ) -> io::Result<()> {
        let fg = match status_code_color {
            StatusCodeColor::Ok => Some(Color::Green),
            StatusCodeColor::Warn => Some(Color::Yellow),
            StatusCodeColor::Error => Some(Color::Red),
            StatusCodeColor::Unknown => None,
        };

        self.0.set_color(color_spec!(Bold).set_fg(fg))?;
        write!(self.0, "{}", res.status())?;
        self.0.reset()?;

        writeln!(self.0)?;

        self.0.flush()
    }
}
