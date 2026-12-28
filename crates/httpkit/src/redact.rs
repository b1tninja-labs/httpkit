//! What `Debug` and error text show in place of values that must not reach a log.
//!
//! The types that hold fields, targets or buffered octets write their `Debug` with these. Each
//! destructures itself in full, so that a field added later has to be decided on.

use core::fmt;
use std::borrow::Cow;

use crate::message::is_tchar;

/// Fields whose whole value is a credential (RFC 9110 section 11, RFC 6265) or, by custom, a key.
pub(crate) const SECRET: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "x-csrf-token",
    "x-amz-security-token",
];

/// Fields whose value is a URI reference.
const URI_VALUED: &[&str] = &["location", "content-location", "referer"];

const HIDDEN: &str = "<redacted>";

/// The field a name means, even one with something stuck to it that a check refused.
fn key(name: &str) -> &str {
    name.split(|c: char| !u8::try_from(c).is_ok_and(is_tchar))
        .find(|run| !run.is_empty())
        .unwrap_or_default()
}

/// The name of a field. Nothing after a `:`, which no name may hold, is shown.
pub(crate) fn name(name: &str) -> Cow<'_, str> {
    match name.split_once(':') {
        Some((before, _)) => Cow::Owned(format!("{before}:{HIDDEN}")),
        None => Cow::Borrowed(name),
    }
}

/// A field value as it may be shown.
pub(crate) enum Value<'a> {
    Hidden,
    Shown(Cow<'a, str>),
}

impl fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hidden => f.write_str(HIDDEN),
            Self::Shown(text) => fmt::Debug::fmt(text, f),
        }
    }
}

/// The value of the field called `field`; `also` names further secret fields.
pub(crate) fn value<'a>(field: &str, value: &'a str, also: &[String]) -> Value<'a> {
    let field = key(field);
    let is = |other: &str| field.eq_ignore_ascii_case(other);
    if SECRET.iter().any(|s| is(s)) || also.iter().any(|s| is(s)) {
        Value::Hidden
    } else if URI_VALUED.iter().any(|s| is(s)) {
        Value::Shown(uri(value))
    } else if is("host") {
        Value::Shown(host(value))
    } else {
        Value::Shown(Cow::Borrowed(value))
    }
}

/// A list of fields; the second element names further secret ones.
pub(crate) struct Fields<'a, S>(pub(crate) &'a [(S, S)], pub(crate) &'a [String]);

impl<S: AsRef<str>> fmt::Debug for Fields<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(fields, also) = self;
        f.debug_list()
            .entries(fields.iter().map(|(n, v)| {
                let n = n.as_ref();
                (name(n), value(n, v.as_ref(), also))
            }))
            .finish()
    }
}

/// A URI reference or request target without its userinfo, query and fragment.
pub(crate) fn uri(text: &str) -> Cow<'_, str> {
    let cut = text.find(['?', '#']);
    let kept = cut.and_then(|at| text.get(..at)).unwrap_or(text);
    let mark = cut.and_then(|at| text.get(at..=at));
    let bare = kept.trim_start();
    let start = if bare.starts_with("//") {
        Some(kept.len().saturating_sub(bare.len()).saturating_add(2))
    } else {
        kept.find("://").map(|at| at.saturating_add(3))
    };
    let userinfo = start.and_then(|start| {
        let rest = kept.get(start..)?;
        let end = rest.find('/').unwrap_or(rest.len());
        let at = rest.get(..end)?.rfind('@')?;
        Some((kept.get(..start)?, rest.get(at..)?))
    });
    if userinfo.is_none() && mark.is_none() {
        return Cow::Borrowed(text);
    }
    let mut out = match userinfo {
        Some((before, after)) => format!("{before}{HIDDEN}{after}"),
        None => kept.to_owned(),
    };
    if let Some(mark) = mark {
        out.push_str(mark);
        out.push_str(HIDDEN);
    }
    Cow::Owned(out)
}

/// A `Host` value without userinfo, which is not allowed there but may have been put there.
pub(crate) fn host(text: &str) -> Cow<'_, str> {
    match text.rsplit_once('@') {
        Some((_, host)) => Cow::Owned(format!("{HIDDEN}@{host}")),
        None => Cow::Borrowed(text),
    }
}

/// Stands for text that is there but not shown.
pub(crate) struct Hidden;

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(HIDDEN)
    }
}

/// Stands for this many octets of content or of a buffer.
pub(crate) struct Octets(pub(crate) usize);

impl fmt::Debug for Octets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}
