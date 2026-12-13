use clap::{Parser, ValueEnum};
use indicatif::ProgressDrawTarget;
use snowchains_core::{
    color_spec,
    web::{
        RetrieveFullTestCases, RetrieveTestCases, StatusCodeColor, Yukicoder,
        YukicoderRetrieveFullTestCasesCredentials, YukicoderRetrieveTestCasesTargets,
    },
};
use std::{
    env, fmt,
    io::{self, IsTerminal as _, Write as _},
};
use termcolor::{BufferedStandardStream, Color, WriteColor as _};

#[derive(Parser, Debug)]
struct Opt {
    #[arg(long)]
    full: bool,

    #[arg(short, long, value_name = "DURATION")]
    timeout: Option<jiff::SignedDuration>,

    #[arg(long, value_name = "VIA", default_value = "prompt")]
    credentials: CredentialsVia,

    #[arg(short, long, value_name = "CONTEST_ID")]
    contest: Option<String>,

    #[arg(
        short,
        long,
        value_name = "PROBLEM_NUMBERS_OR_SLUGS_IN_CONTEST",
        required_unless_present = "contest"
    )]
    problems: Option<Vec<String>>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
enum CredentialsVia {
    Prompt,
    Env,
}

fn main() -> anyhow::Result<()> {
    let Opt {
        full,
        timeout,
        credentials,
        problems,
        contest,
    } = Opt::parse();

    let outcome = Yukicoder::exec(RetrieveTestCases {
        targets: match (contest, problems) {
            (None, None) => unreachable!(),
            (None, Some(problem_nos)) => {
                YukicoderRetrieveTestCasesTargets::ProblemNos(problem_nos.into_iter().collect())
            }
            (Some(contest), problem_indexes) => YukicoderRetrieveTestCasesTargets::Contest(
                contest,
                problem_indexes.map(|ps| ps.into_iter().collect()),
            ),
        },
        credentials: (),
        full: if full {
            Some(RetrieveFullTestCases {
                credentials: YukicoderRetrieveFullTestCasesCredentials {
                    api_key: match credentials {
                        CredentialsVia::Prompt => {
                            rpassword::read_password_from_tty(Some("yukicoder API Key: "))?
                        }
                        CredentialsVia::Env => env::var("YUKICODER_API_KEY")?,
                    },
                },
            })
        } else {
            None
        },
        cookie_storage: (),
        timeout: timeout.map(TryInto::try_into).transpose()?,
        shell: Shell::new(),
    })?;

    dbg!(outcome);

    Ok(())
}

struct Shell(BufferedStandardStream);

impl Shell {
    fn new() -> Self {
        Self(BufferedStandardStream::stderr(
            if io::stderr().is_terminal() {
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
