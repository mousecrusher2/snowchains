//! Snapshot tests for retrieving sample test cases from `atcoder.jp`.

use insta::{assert_debug_snapshot, assert_json_snapshot};
use reqwest::{Method, StatusCode};
use snowchains_core::web::{
    Atcoder, CookieStorage, ProblemsInContest, RetrieveTestCases, StatusCodeColor,
};
use std::{
    fmt,
    io::{self, Read as _},
    time::Duration,
};
use url::Url;

#[test]
#[ignore = "accesses AtCoder"]
fn abc003_samples() -> anyhow::Result<()> {
    test("abc003")
}

#[test]
#[ignore = "accesses AtCoder"]
fn abc007_samples() -> anyhow::Result<()> {
    test("abc007")
}

#[test]
#[ignore = "accesses AtCoder"]
fn abc019_samples() -> anyhow::Result<()> {
    test("abc019")
}

#[test]
#[ignore = "accesses AtCoder"]
fn agc028_samples() -> anyhow::Result<()> {
    test("agc028")
}

#[test]
#[ignore = "accesses AtCoder"]
fn agc044_samples() -> anyhow::Result<()> {
    test("agc044")
}

#[test]
#[ignore = "accesses AtCoder"]
fn agc047_samples() -> anyhow::Result<()> {
    test("agc047")
}

#[test]
#[ignore = "accesses AtCoder"]
fn arc019_samples() -> anyhow::Result<()> {
    test("arc019")
}

#[test]
#[ignore = "accesses AtCoder"]
fn arc021_samples() -> anyhow::Result<()> {
    test("arc021")
}

fn test(contest: &str) -> anyhow::Result<()> {
    const TIMEOUT: Option<Duration> = Some(Duration::from_secs(30));

    struct Shell<'a>(&'a mut Vec<Message>);

    impl snowchains_core::web::Shell for Shell<'_> {
        fn print_ansi(&mut self, message: &[u8]) -> io::Result<()> {
            fn from_utf8(bytes: impl AsRef<[u8]>) -> io::Result<String> {
                let mut ret = String::new();
                bytes.as_ref().read_to_string(&mut ret)?;
                Ok(ret)
            }

            self.0.push(Message::PrintAnsi(from_utf8(message)?));
            Ok(())
        }

        fn warn<T: fmt::Display>(&mut self, message: T) -> io::Result<()> {
            self.0.push(Message::Warn(message.to_string()));
            Ok(())
        }

        fn on_request(&mut self, req: &reqwest::blocking::Request) -> io::Result<()> {
            self.0
                .push(Message::OnRequest(req.method().clone(), req.url().clone()));
            Ok(())
        }

        fn on_response(
            &mut self,
            res: &reqwest::blocking::Response,
            status_code_color: StatusCodeColor,
        ) -> io::Result<()> {
            self.0
                .push(Message::OnResponse(res.status(), status_code_color));
            Ok(())
        }
    }

    #[expect(dead_code)] // read only through `Debug` (snapshots)
    #[derive(Debug)]
    enum Message {
        PrintAnsi(String),
        Warn(String),
        OnRequest(Method, Url),
        OnResponse(StatusCode, StatusCodeColor),
    }

    let mut messages = vec![];
    let cookies_dir = tempfile::tempdir()?;

    let outcome = Atcoder::exec(RetrieveTestCases {
        targets: ProblemsInContest::Indexes {
            contest: contest.to_owned(),
            problems: None,
        },
        credentials: (),
        full: None,
        cookie_storage: CookieStorage::with_jsonl(cookies_dir.path().join("cookies.jsonl"))?,
        timeout: TIMEOUT,
        shell: Shell(&mut messages),
    })?;

    assert_json_snapshot!(format!("{}_samples_outcome", contest), outcome);
    assert_debug_snapshot!(format!("{}_samples_messages", contest), messages);
    Ok(())
}
