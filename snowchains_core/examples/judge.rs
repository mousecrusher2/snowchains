use anyhow::{Context as _, bail};
use clap::Parser;
use indicatif::ProgressDrawTarget;
use maplit::btreemap;
use snowchains_core::{judge::CommandExpression, testsuite::TestSuite};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, IsTerminal as _},
    path::PathBuf,
};
use termcolor::BufferedStandardStream;

#[derive(Parser, Debug)]
struct Opt {
    #[arg(long, value_name = "NAME")]
    testcases: Option<Vec<String>>,

    file: PathBuf,

    #[arg(raw = true, required = true)]
    args: Vec<OsString>,
}

fn main() -> anyhow::Result<()> {
    let Opt {
        testcases,
        file,
        args,
    } = Opt::parse();

    let cwd = env::current_dir().with_context(|| "Could not get the current directory")?;
    let file = cwd.join(file.strip_prefix(".").unwrap_or(&file));

    let test_suite =
        fs::read(&file).with_context(|| format!("Could not read `{}`", file.display()))?;

    // read plain `yes`, `017`, `1_000` etc. as strings, as serde_yaml 0.8 did
    let mut options = serde_saphyr::Options::default();
    options.strict_booleans = true;
    options.leading_zero_numbers_as_strings = true;
    options.allow_numeric_underscores = false;

    let test_suite = serde_saphyr::from_slice_with_options(&test_suite, options)
        .with_context(|| format!("Could not parse the test file at `{}`", file.display()))?;

    let test_suite = match test_suite {
        TestSuite::Batch(test_suite) => test_suite,
        _ => bail!("Only `Batch` is supported"),
    };

    let test_cases = test_suite.load_test_cases(
        file.parent().expect("should have file name"),
        testcases.map(|ss| ss.into_iter().collect()),
        |_| todo!(),
    )?;

    let outcome = snowchains_core::judge::judge(
        ProgressDrawTarget::stderr(),
        tokio::signal::ctrl_c,
        &CommandExpression {
            program: args[0].clone(),
            args: args[1..].to_owned(),
            cwd,
            env: btreemap!(),
        },
        &test_cases,
    )?;

    let stdout = BufferedStandardStream::stdout(if io::stdout().is_terminal() {
        termcolor::ColorChoice::Auto
    } else {
        termcolor::ColorChoice::Never
    });

    eprintln!();
    outcome.print_pretty(stdout, None)?;

    Ok(())
}
