# snowchains (fork)

[![CI](https://github.com/mousecrusher2/snowchains/actions/workflows/ci.yml/badge.svg)](https://github.com/mousecrusher2/snowchains/actions/workflows/ci.yml)

A fork of [qryxip/snowchains](https://github.com/qryxip/snowchains), maintained solely to provide `snowchains_core` for [mousecrusher2/cargo-compete](https://github.com/mousecrusher2/cargo-compete) (a fork of [qryxip/cargo-compete](https://github.com/qryxip/cargo-compete)). It is not intended for any other use.

## Differences from upstream

- Removed login for AtCoder because AtCoder introduced a CAPTCHA on its login page; operations requiring authentication expect session cookies
- Removed system test case retrieval for AtCoder because system test cases are no longer published
- Updated dependencies

## Development

Tests that access the live websites are marked `#[ignore]`. Running the Codeforces test requires the `CODEFORCES_USERNAME` and `CODEFORCES_PASSWORD` environment variables.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
