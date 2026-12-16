use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What a value a person types for a template input must be.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputRules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_length: Option<u32>,
    /// A regular expression the whole value must match, in the syntax Rust's `regex` and
    /// JavaScript share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<InputFormat>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum InputFormat {
    Email,
}

/// The rule a value broke. It never holds the value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputRuleBroken {
    TooShort(u32),
    TooLong(u32),
    NotEmail,
    NoMatch(String),
    BadPattern(String),
}

impl fmt::Display for InputRuleBroken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(min) => write!(f, "must be at least {min} characters"),
            Self::TooLong(max) => write!(f, "must be at most {max} characters"),
            Self::NotEmail => f.write_str("must be an email address"),
            Self::NoMatch(pattern) => write!(f, "must match {pattern}"),
            Self::BadPattern(err) => write!(f, "has a pattern that doesn't compile: {err}"),
        }
    }
}

impl InputRules {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// # Errors
    /// The first rule `text` breaks.
    pub fn check(&self, text: &str) -> Result<(), InputRuleBroken> {
        let length = text.chars().count();
        if let Some(min) = self.min_length
            && length < min as usize
        {
            return Err(InputRuleBroken::TooShort(min));
        }
        if let Some(max) = self.max_length
            && length > max as usize
        {
            return Err(InputRuleBroken::TooLong(max));
        }
        if self.format == Some(InputFormat::Email) && !is_email(text) {
            return Err(InputRuleBroken::NotEmail);
        }
        if let Some(pattern) = &self.pattern {
            let compiled =
                whole_match(pattern).map_err(|err| InputRuleBroken::BadPattern(err.to_string()))?;
            if !compiled.is_match(text) {
                return Err(InputRuleBroken::NoMatch(pattern.clone()));
            }
        }
        Ok(())
    }

    /// # Errors
    /// Why the rules can't hold for any value.
    pub fn validate(&self) -> Result<(), String> {
        if let (Some(min), Some(max)) = (self.min_length, self.max_length)
            && min > max
        {
            return Err(format!("minLength {min} is more than maxLength {max}"));
        }
        if let Some(pattern) = &self.pattern
            && let Err(err) = whole_match(pattern)
        {
            return Err(format!("pattern doesn't compile: {err}"));
        }
        Ok(())
    }
}

fn whole_match(pattern: &str) -> Result<regex::Regex, regex::Error> {
    regex::Regex::new(pattern)?;
    regex::Regex::new(&format!("^(?:{pattern})$"))
}

fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && domain
            .split('.')
            .all(|label| !label.is_empty() && !label.contains('@'))
}
