//! Core library for accessing competitive programming platforms, managing test suites, and
//! judging solutions locally.

/// Constructs a [`termcolor::ColorSpec`] with `reset` disabled and applies the given style
/// modifiers.
///
/// Supported modifiers (separated by commas or whitespace) are `Fg(color)`, `Bg(color)`, `Bold`,
/// `Italic`, `Underline`, and `Intense`. Evaluates to a `&mut termcolor::ColorSpec` borrowing a
/// temporary [`termcolor::ColorSpec`], suitable for passing directly to
/// [`termcolor::WriteColor::set_color`].
///
/// # Examples
///
/// ```
/// use snowchains_core::color_spec;
/// use termcolor::Color;
///
/// let spec = color_spec!(Bold, Fg(Color::Green)).clone();
/// assert!(spec.bold());
/// assert_eq!(spec.fg(), Some(&Color::Green));
/// assert!(!spec.reset());
/// ```
#[macro_export]
macro_rules! color_spec {
    ($($tt:tt)*) => {
        $crate::_color_spec_inner!(@acc(::termcolor::ColorSpec::new().set_reset(false)), @rest($($tt)*))
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! _color_spec_inner {
    (@acc($acc:expr), @rest()) => {
        $acc
    };
    (@acc($acc:expr), @rest(, $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Fg($color:expr) $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_fg(::std::option::Option::Some($color))), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Bg($color:expr) $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_bg(::std::option::Option::Some($color))), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Bold $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_bold(true)), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Italic $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_italic(true)), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Underline $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_underline(true)), @rest($($rest)*))
    };
    (@acc($acc:expr), @rest(Intense $($rest:tt)*)) => {
        $crate::_color_spec_inner!(@acc($acc.set_intense(true)), @rest($($rest)*))
    };
}

pub mod judge;
pub mod testsuite;
pub mod web;

pub(crate) fn align_left(s: &str, n: usize) -> String {
    use unicode_width::UnicodeWidthStr as _;

    let spaces = n.saturating_sub(s.width());
    s.chars().chain(itertools::repeat_n(' ', spaces)).collect()
}

pub(crate) fn align_right(s: &str, n: usize) -> String {
    use unicode_width::UnicodeWidthStr as _;

    let spaces = n.saturating_sub(s.width());
    itertools::repeat_n(' ', spaces).chain(s.chars()).collect()
}
