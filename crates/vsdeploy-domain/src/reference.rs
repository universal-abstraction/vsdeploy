//! References to objects (D27a, D27b, D35): what a person types for one (an
//! ID, a prefix of it or, for a Release and a Revision, its number), and the
//! object a command or an answer refers to, with the parent that scopes it.
use crate::{
    id::{InstallationId, OperationId, PlanId, ReleaseId, RevisionId},
    value::{ReleaseSequence, RevisionNumber, ValueError},
};
use std::{fmt, str::FromStr};
use uuid::Uuid;

/// The fewest hex digits a prefix may have.
pub const PREFIX_MIN_DIGITS: usize = 4;
/// A Release or Revision number has fewer decimal digits than an ID is
/// shown with, so a shown ID is never read as a number (D35).
const NUMBER_MAX_DIGITS: usize = SHOWN_DIGITS - 1;
/// The digits of a whole UUID; a prefix this long names exactly one ID.
const UUID_DIGITS: usize = 32;
/// The hex digits an ID is shown with in `text` (D27a): 32 random bits of
/// a `UUIDv4`, unique in practice; a prefix that matches several objects is
/// refused with the candidates.
pub const SHOWN_DIGITS: usize = 8;

/// The first `digits` hex digits of `id` (clamped to 4 to 32): what is
/// shown can be typed back as an [`IdPrefix`] (D35).
pub fn abbreviated(id: Uuid, digits: usize) -> String {
    shortened(&id.simple().to_string(), digits)
}

/// [`abbreviated`] for the text of an ID, with or without its dashes.
pub fn shortened(id: &str, digits: usize) -> String {
    let text: String = id.chars().filter(|digit| *digit != '-').collect();
    text.chars()
        .take(digits.clamp(PREFIX_MIN_DIGITS, UUID_DIGITS))
        .collect()
}

/// The start of an ID as a person types it: 4 to 32 hex digits. Dashes are
/// ignored and case is folded, so `9F3E-1A2B` and `9f3e1a2b` are the same.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IdPrefix(String);

impl IdPrefix {
    /// The lowercase hex digits, without dashes.
    pub fn digits(&self) -> &str {
        &self.0
    }

    /// Whether the prefix is a whole ID.
    pub fn is_exact(&self) -> bool {
        self.0.len() == UUID_DIGITS
    }

    /// The whole ID this prefix spells, as an ID type, if it is one.
    pub fn exact<T: FromStr>(&self) -> Option<T> {
        if self.is_exact() {
            hyphenated(&self.0).parse().ok()
        } else {
            None
        }
    }

    /// The smallest and the largest ID with this prefix, in the lowercase
    /// hyphenated form of D19, so a Store can find them as a key range.
    pub fn bounds(&self) -> (String, String) {
        let padded = |fill: char| {
            let mut digits = self.0.clone();
            digits.extend(std::iter::repeat_n(fill, UUID_DIGITS - self.0.len()));
            hyphenated(&digits)
        };
        (padded('0'), padded('f'))
    }

    pub fn matches(&self, id: Uuid) -> bool {
        id.simple().to_string().starts_with(&self.0)
    }
}

/// Insert the dashes of the D19 form into 32 hex digits.
fn hyphenated(digits: &str) -> String {
    let mut text = String::with_capacity(36);
    for (index, digit) in digits.chars().enumerate() {
        if matches!(index, 8 | 12 | 16 | 20) {
            text.push('-');
        }
        text.push(digit);
    }
    text
}

impl FromStr for IdPrefix {
    type Err = ValueError;
    fn from_str(text: &str) -> Result<Self, ValueError> {
        const ERROR: ValueError = ValueError::new(
            "ID prefix",
            "expected 4 to 32 hex digits; dashes are ignored",
        );
        let mut digits = String::with_capacity(UUID_DIGITS);
        for character in text.chars() {
            match character {
                '-' => {}
                hex if hex.is_ascii_hexdigit() => digits.push(hex.to_ascii_lowercase()),
                _ => return Err(ERROR),
            }
        }
        if !(PREFIX_MIN_DIGITS..=UUID_DIGITS).contains(&digits.len()) {
            return Err(ERROR);
        }
        Ok(Self(digits))
    }
}

/// What a person types for an object that has a number (D35): its ID or a
/// prefix of it, or its number. Up to 7 decimal digits are a number; anything
/// longer, such as the 8 digits an ID is shown with, is a prefix.
macro_rules! numbered_reference {
    ($(#[$meta:meta])* $name:ident, $number:ty, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            Id(IdPrefix),
            Number($number),
        }
        impl FromStr for $name {
            type Err = ValueError;
            fn from_str(text: &str) -> Result<Self, ValueError> {
                const NUMBER: ValueError = ValueError::new($kind, "a number starts at 1");
                let decimal = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
                if decimal && text.len() <= NUMBER_MAX_DIGITS {
                    return match text.parse::<u64>() {
                        Ok(number) if number >= 1 => Ok(Self::Number(<$number>::new(number))),
                        Ok(_) | Err(_) => Err(NUMBER),
                    };
                }
                text.parse().map(Self::Id)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Id(prefix) => prefix.fmt(f),
                    Self::Number(number) => number.fmt(f),
                }
            }
        }
        impl From<IdPrefix> for $name {
            fn from(prefix: IdPrefix) -> Self {
                Self::Id(prefix)
            }
        }
    };
}
numbered_reference!(
    /// A Release as a person names it: by ID, prefix or its number in the
    /// Project.
    ReleaseRef,
    ReleaseSequence,
    "Release"
);
numbered_reference!(
    /// A Revision as a person names it: by ID, prefix or its number in the
    /// Installation.
    RevisionRef,
    RevisionNumber,
    "Revision"
);

impl fmt::Display for IdPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Debug for IdPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdPrefix({})", self.0)
    }
}
impl serde::Serialize for IdPrefix {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("IdPrefix", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for IdPrefix {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("IdPrefix", deserializer)
    }
}

/// One object a request or an answer names. Revisions and Plans belong to an
/// Installation, so their reference carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reference {
    Release(ReleaseId),
    Installation(InstallationId),
    Revision {
        installation: InstallationId,
        revision: RevisionId,
    },
    Plan {
        installation: InstallationId,
        plan: PlanId,
    },
    Operation(OperationId),
}

impl Reference {
    /// The object's own ID.
    pub fn uuid(&self) -> Uuid {
        match self {
            Self::Release(id) => id.as_uuid(),
            Self::Installation(id) => id.as_uuid(),
            Self::Revision { revision, .. } => revision.as_uuid(),
            Self::Plan { plan, .. } => plan.as_uuid(),
            Self::Operation(id) => id.as_uuid(),
        }
    }

    /// The kind of object, for people: "Revision".
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Release(_) => "Release",
            Self::Installation(_) => "Installation",
            Self::Revision { .. } => "Revision",
            Self::Plan { .. } => "Plan",
            Self::Operation(_) => "operation",
        }
    }
}

/// The object's own ID in the D19 form.
impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.uuid().hyphenated(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_ignore_dashes_and_case_and_need_four_to_32_digits() {
        let prefix: IdPrefix = "9F3E-1a2B".parse().unwrap();
        assert_eq!(prefix.digits(), "9f3e1a2b");
        assert!("abc".parse::<IdPrefix>().is_err());
        assert!("a-b-c".parse::<IdPrefix>().is_err());
        assert!("abcd".parse::<IdPrefix>().is_ok());
        assert!("abcg".parse::<IdPrefix>().is_err());
        assert!("".parse::<IdPrefix>().is_err());
        for decimal in ["1234", "12345678", "0000-0000", "1234a"] {
            assert!(decimal.parse::<IdPrefix>().is_ok(), "{decimal}");
        }
        let whole = "123e4567-e89b-12d3-a456-426614174000";
        assert!(whole.parse::<IdPrefix>().unwrap().is_exact());
        let id: RevisionId = whole.parse().unwrap();
        let typed = whole
            .to_uppercase()
            .replace('-', "")
            .parse::<IdPrefix>()
            .unwrap();
        assert_eq!(typed.exact::<RevisionId>(), Some(id));
        assert_eq!(prefix.exact::<RevisionId>(), None);
        assert!(format!("{whole}0").parse::<IdPrefix>().is_err());
    }

    #[test]
    fn bounds_cover_exactly_the_ids_with_the_prefix_across_dashes() {
        for text in [
            "9f3e",
            "9f3e1a2b",
            "9f3e1a2b4",
            "9f3e1a2b4c71d",
            "123e4567e89b12d3a456426614174000",
        ] {
            let prefix: IdPrefix = text.parse().unwrap();
            let (low, high) = prefix.bounds();
            assert_eq!(low.len(), 36);
            assert_eq!(high.len(), 36);
            for candidate in [
                Uuid::parse_str(&low).unwrap(),
                Uuid::parse_str(&high).unwrap(),
            ] {
                assert!(prefix.matches(candidate));
            }
            let inside = Uuid::parse_str(&low).unwrap().hyphenated().to_string();
            assert!(low <= inside && inside <= high);
        }
        let (low, high) = "9f3e1a2b4".parse::<IdPrefix>().unwrap().bounds();
        assert_eq!(low, "9f3e1a2b-4000-0000-0000-000000000000");
        assert_eq!(high, "9f3e1a2b-4fff-ffff-ffff-ffffffffffff");
        let outside = "9f3e1a2b-5000-0000-0000-000000000000";
        assert!(outside > high.as_str());
    }

    #[test]
    fn a_shown_id_is_a_prefix_that_can_be_typed_back() {
        let own = Uuid::parse_str("9f3e1a2b-4c71-4d2e-8a10-55c3e0f1b2a7").unwrap();
        assert_eq!(abbreviated(own, SHOWN_DIGITS), "9f3e1a2b");
        assert_eq!(abbreviated(own, 99).len(), 32);
        let shown: IdPrefix = abbreviated(own, SHOWN_DIGITS).parse().unwrap();
        assert!(shown.matches(own));
        // An ID that starts with eight decimal digits is shown with eight,
        // and they are typed back as a prefix, also where a number fits.
        let decimal = Uuid::parse_str("12345678-9012-4d2e-8a10-55c3e0f1b2a7").unwrap();
        assert_eq!(abbreviated(decimal, SHOWN_DIGITS), "12345678");
        let shown: IdPrefix = abbreviated(decimal, SHOWN_DIGITS).parse().unwrap();
        assert!(shown.matches(decimal));
        assert!(matches!(
            abbreviated(decimal, SHOWN_DIGITS).parse::<RevisionRef>().unwrap(),
            RevisionRef::Id(prefix) if prefix.matches(decimal)
        ));
    }

    /// D35: an ID, a prefix and a number are three forms no text shares.
    #[test]
    fn a_number_a_prefix_and_an_id_cannot_be_confused() {
        let number = |text: &str| text.parse::<RevisionRef>();
        assert_eq!(
            number("6").unwrap(),
            RevisionRef::Number(RevisionNumber::new(6))
        );
        assert_eq!(
            "1234567".parse::<ReleaseRef>().unwrap(),
            ReleaseRef::Number(ReleaseSequence::new(1_234_567))
        );
        assert!(matches!(
            "12345678".parse::<ReleaseRef>().unwrap(),
            ReleaseRef::Id(prefix) if prefix.digits() == "12345678"
        ));
        assert!(matches!(number("9f3e1a2b").unwrap(), RevisionRef::Id(_)));
        assert!(matches!(number("1234a").unwrap(), RevisionRef::Id(_)));
        let id = "12345678-9012-4012-8910-553309112237";
        assert!(
            matches!(number(id).unwrap(), RevisionRef::Id(prefix) if prefix.is_exact()),
            "a whole ID of decimal digits is an ID"
        );
        assert!(
            matches!(number(&id.replace('-', "")).unwrap(), RevisionRef::Id(prefix) if prefix.is_exact())
        );
        for refused in [
            "0",
            "#6",
            "-6",
            "6.0",
            "",
            "0000000",
            "999999999999999999999999999999999",
            "12-3",
        ] {
            assert!(number(refused).is_err(), "{refused}");
        }
        assert_eq!(number("6").unwrap().to_string(), "#6");
        assert_eq!("7".parse::<ReleaseRef>().unwrap().to_string(), "7");
    }

    #[test]
    fn a_reference_shows_its_own_id() {
        let installation = InstallationId::generate();
        let revision = RevisionId::generate();
        let reference = Reference::Revision {
            installation,
            revision,
        };
        assert_eq!(reference.to_string(), revision.to_string());
        assert_eq!(reference.kind(), "Revision");
    }
}
