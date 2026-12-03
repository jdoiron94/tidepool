//! Names for saved captures, made from a template such as `Tidepool_{date}_{time}`.
//!
//! A template is text with placeholders in braces. A backslash escapes `{`, `}` and `\`; any
//! other backslash is kept as it is. The extension isn't part of the template: it comes from the
//! format the capture is saved in.

use std::fmt::Write as _;

/// The template captures are named with unless the config says otherwise. It gives names such
/// as `Tidepool_2026-12-02_09-01-43`.
pub const DEFAULT: &str = "Tidepool_{date}_{time}";

/// How many characters `{random}` gives.
const RANDOM_LENGTH: usize = 10;
const RANDOM_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// The placeholders a template can use, with what each gives.
pub const PLACEHOLDERS: [(&str, &str); 12] = [
    ("{date}", "The date, such as 2026-12-02"),
    ("{time}", "The time, such as 09-01-43"),
    ("{year}", "The year, such as 2026"),
    ("{month}", "The month, from 01 to 12"),
    ("{day}", "The day of the month, from 01 to 31"),
    ("{hour}", "The hour, from 00 to 23"),
    ("{minute}", "The minute, from 00 to 59"),
    ("{second}", "The second, from 00 to 59"),
    ("{mode}", "region, window, monitor or desktop"),
    ("{width}", "The capture's width in pixels"),
    ("{height}", "The capture's height in pixels"),
    ("{random}", "Ten random letters and digits"),
];

/// A parsed file name template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNameTemplate {
    source: String,
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Date,
    Time,
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Mode,
    Width,
    Height,
    Random,
}

/// What a capture's name can be made from.
#[derive(Debug, Clone, Copy)]
pub struct NameContext<'a> {
    /// When the capture was taken, in local time.
    pub time: LocalTime,
    /// How it was taken: `region`, `window`, `monitor` or `desktop`.
    pub mode: &'a str,
    pub width: u32,
    pub height: u32,
}

/// A moment in local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl FileNameTemplate {
    /// Parses `source`, or says what's wrong with it.
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.is_empty() {
            return Err("the file name is empty".to_owned());
        }
        if source.starts_with('.') {
            return Err(
                "a file name starting with . would make the capture a hidden file".to_owned(),
            );
        }
        if source.contains('/') {
            return Err("a file name can't contain /".to_owned());
        }
        if source.chars().any(char::is_control) {
            return Err(
                "a file name can't contain control characters, such as a line break".to_owned(),
            );
        }

        let mut parts = Vec::new();
        let mut text = String::new();
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars
                    .peek()
                    .is_some_and(|next| matches!(next, '{' | '}' | '\\')) =>
                {
                    text.extend(chars.next());
                }
                '{' => {
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) => name.push(c),
                            None => {
                                return Err(format!("the {{ before `{name}` is never closed"));
                            }
                        }
                    }
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(placeholder(&name)?);
                }
                '}' => return Err("a } has no matching {; write \\} for a literal }".to_owned()),
                c => text.push(c),
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(Self {
            source: source.to_owned(),
            parts,
        })
    }

    /// The template as written.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The name for a capture, without its extension.
    pub fn render(&self, context: &NameContext) -> String {
        self.render_with(context, random_text)
    }

    fn render_with(&self, context: &NameContext, mut random: impl FnMut() -> String) -> String {
        let t = context.time;
        let mut name = String::new();
        for part in &self.parts {
            // Writing to a String can't fail.
            let _ = match part {
                Part::Text(text) => write!(name, "{text}"),
                Part::Date => write!(name, "{:04}-{:02}-{:02}", t.year, t.month, t.day),
                Part::Time => write!(name, "{:02}-{:02}-{:02}", t.hour, t.minute, t.second),
                Part::Year => write!(name, "{:04}", t.year),
                Part::Month => write!(name, "{:02}", t.month),
                Part::Day => write!(name, "{:02}", t.day),
                Part::Hour => write!(name, "{:02}", t.hour),
                Part::Minute => write!(name, "{:02}", t.minute),
                Part::Second => write!(name, "{:02}", t.second),
                Part::Mode => write!(name, "{}", context.mode),
                Part::Width => write!(name, "{}", context.width),
                Part::Height => write!(name, "{}", context.height),
                Part::Random => write!(name, "{}", random()),
            };
        }
        name
    }
}

impl Default for FileNameTemplate {
    fn default() -> Self {
        Self::parse(DEFAULT).expect("the default template is valid")
    }
}

fn placeholder(name: &str) -> Result<Part, String> {
    Ok(match name {
        "date" => Part::Date,
        "time" => Part::Time,
        "year" => Part::Year,
        "month" => Part::Month,
        "day" => Part::Day,
        "hour" => Part::Hour,
        "minute" => Part::Minute,
        "second" => Part::Second,
        "mode" => Part::Mode,
        "width" => Part::Width,
        "height" => Part::Height,
        "random" => Part::Random,
        _ => {
            let names: Vec<&str> = PLACEHOLDERS.iter().map(|(name, _)| *name).collect();
            let (last, rest) = names.split_last().expect("there are placeholders");
            return Err(format!(
                "`{{{name}}}` isn't a placeholder file names can use; they can use {} and {last}",
                rest.join(", ")
            ));
        }
    })
}

/// Random lowercase letters and digits, enough that a name can't be guessed.
fn random_text() -> String {
    let mut text = String::with_capacity(RANDOM_LENGTH);
    let mut bytes = [0; 2 * RANDOM_LENGTH];
    while text.len() < RANDOM_LENGTH {
        if getrandom::fill(&mut bytes).is_err() {
            // The kernel's random source doesn't fail in practice. A name that's only unlikely
            // to clash is still better than no capture.
            let fallback = std::hash::BuildHasher::hash_one(
                &std::collections::hash_map::RandomState::new(),
                std::time::SystemTime::now(),
            );
            bytes
                .iter_mut()
                .zip(fallback.to_le_bytes().iter().cycle())
                .for_each(|(b, f)| *b ^= f);
        }
        // Only bytes below the largest multiple of 36 are used, so each character is as likely.
        text.extend(
            bytes
                .iter()
                .filter(|byte| usize::from(**byte) < 252)
                .map(|byte| char::from(RANDOM_ALPHABET[usize::from(*byte) % 36]))
                .take(RANDOM_LENGTH - text.len()),
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: NameContext = NameContext {
        time: LocalTime {
            year: 2026,
            month: 12,
            day: 2,
            hour: 9,
            minute: 1,
            second: 43,
        },
        mode: "region",
        width: 1920,
        height: 1080,
    };

    fn render(template: &str) -> String {
        FileNameTemplate::parse(template)
            .unwrap()
            .render_with(&CONTEXT, || "abc123".to_owned())
    }

    fn problem(template: &str) -> String {
        FileNameTemplate::parse(template).unwrap_err()
    }

    #[test]
    fn the_default_gives_the_names_captures_always_had() {
        assert_eq!(
            FileNameTemplate::default().render(&CONTEXT),
            "Tidepool_2026-12-02_09-01-43"
        );
    }

    #[test]
    fn placeholders_are_filled_in() {
        assert_eq!(
            render("{year}{month}{day}-{hour}{minute}{second} {mode} {width}x{height} {random}"),
            "20261202-090143 region 1920x1080 abc123"
        );
    }

    #[test]
    fn every_placeholder_listed_can_be_used() {
        for (name, _) in PLACEHOLDERS {
            assert!(FileNameTemplate::parse(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn backslashes_escape_braces() {
        assert_eq!(render(r"\{x\} \\ \d {date}"), r"{x} \ \d 2026-12-02");
    }

    #[test]
    fn random_text_is_letters_and_digits_that_differ_each_time() {
        let template = FileNameTemplate::parse("{random}").unwrap();
        let first = template.render(&CONTEXT);
        assert_eq!(first.len(), RANDOM_LENGTH);
        assert!(
            first.bytes().all(|b| RANDOM_ALPHABET.contains(&b)),
            "{first}"
        );
        assert_ne!(first, template.render(&CONTEXT));
    }

    #[test]
    fn unknown_placeholders_are_rejected() {
        let problem = problem("{app}_{date}");
        assert!(
            problem.starts_with("`{app}` isn't a placeholder"),
            "{problem}"
        );
        assert!(problem.ends_with("{height} and {random}"), "{problem}");
    }

    #[test]
    fn names_that_cant_be_files_are_rejected() {
        assert!(problem("").contains("empty"));
        assert!(problem("shots/{date}").contains("/"));
        assert!(problem(".{date}").contains("hidden"));
        assert!(problem("a\nb").contains("control characters"));
    }

    #[test]
    fn unbalanced_braces_are_rejected() {
        assert!(problem("{date").contains("never closed"));
        assert!(problem("date}").contains("no matching"));
    }
}
