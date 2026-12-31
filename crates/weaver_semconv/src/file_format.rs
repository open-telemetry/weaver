// SPDX-License-Identifier: Apache-2.0

//! Weaver file format identifiers

use std::{fmt, str::FromStr};

/// Minor version shared by every v2 file format.
pub const V2_MINOR: u32 = 0;

/// Kind of weaver file, the part of `file_format` before the `/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Semantic convention definition file (`definition/...`)
    Definition,
    /// Manifest definition file (`definition_manifest/...`)
    DefinitionManifest,
    /// Manifest publication file (`manifest/...`)
    PublicationManifest,
    /// Resolved registry (`resolved/...`)
    Resolved,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::DefinitionManifest => "definition_manifest",
            Self::PublicationManifest => "manifest",
            Self::Resolved => "resolved",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "definition" => Some(Self::Definition),
            "definition_manifest" => Some(Self::DefinitionManifest),
            "manifest" => Some(Self::PublicationManifest),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

/// A weaver `file_format`: `<kind>/<major>.<minor>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFormat {
    /// Kind of file
    pub kind: Kind,
    /// Major version
    pub major: u32,
    /// Minor version
    pub minor: u32,
}

impl FileFormat {
    /// Latest `definition/1.<minor>` written by this build.
    pub const DEFINITION_V1: Self = Self::new(Kind::Definition, 1, 0);
    /// Latest `definition/2.<minor>` written by this build.
    pub const DEFINITION_V2: Self = Self::new(Kind::Definition, 2, V2_MINOR);
    /// Latest `definition_manifest/2.<minor>` written by this build.
    pub const DEFINITION_MANIFEST_V2: Self = Self::new(Kind::DefinitionManifest, 2, V2_MINOR);
    /// Latest `manifest/2.<minor>` written by this build.
    pub const PUBLICATION_MANIFEST_V2: Self = Self::new(Kind::PublicationManifest, 2, V2_MINOR);
    /// Latest `resolved/1.<minor>` written by this build.
    pub const RESOLVED_V1: Self = Self::new(Kind::Resolved, 1, 0);
    /// Latest `resolved/2.<minor>` written by this build.
    pub const RESOLVED_V2: Self = Self::new(Kind::Resolved, 2, V2_MINOR);

    const KNOWN: [Self; 6] = [
        Self::DEFINITION_V1,
        Self::DEFINITION_V2,
        Self::DEFINITION_MANIFEST_V2,
        Self::PUBLICATION_MANIFEST_V2,
        Self::RESOLVED_V1,
        Self::RESOLVED_V2,
    ];

    /// Creates a file format from its parts.
    #[must_use]
    pub const fn new(kind: Kind, major: u32, minor: u32) -> Self {
        Self { kind, major, minor }
    }
}

/// Formats the `file_format` string as it appears in files.
/// Definition files omit a `.0` minor, matching `definition/1` and `definition/2` files written before minors existed.
impl fmt::Display for FileFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { kind, major, minor } = *self;
        let name = kind.name();
        match (kind, minor) {
            (Kind::Definition, 0) => write!(f, "{name}/{major}"),
            _ => write!(f, "{name}/{major}.{minor}"),
        }
    }
}

/// A string that isn't a known `file_format`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown file_format '{0}'")]
pub struct UnknownFileFormat(pub String);

/// Accepts `<kind>/<major>` or `<kind>/<major>.<minor>` for a known kind and major.
/// Minor versions only add optional content, so any minor is accepted.
impl FromStr for FileFormat {
    type Err = UnknownFileFormat;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `u32::from_str` accepts a leading `+`, so require digits only, with no leading zeros.
        fn parse_digits(s: &str) -> Option<u32> {
            let canonical = s == "0" || !s.starts_with('0');
            (canonical && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
        }

        let parse = || {
            let (name, version) = s.split_once('/')?;
            let kind = Kind::from_name(name)?;
            let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
            let major = parse_digits(major)?;
            let minor = parse_digits(minor)?;
            Self::KNOWN
                .iter()
                .any(|known| known.kind == kind && known.major == major)
                .then_some(Self::new(kind, major, minor))
        };
        parse().ok_or_else(|| UnknownFileFormat(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_file_format_round_trips() {
        for format in [
            FileFormat::new(Kind::Definition, 1, 0),
            FileFormat::new(Kind::Definition, 2, 3),
            FileFormat::new(Kind::DefinitionManifest, 2, 0),
            FileFormat::new(Kind::PublicationManifest, 2, 1),
            FileFormat::new(Kind::Resolved, 1, 2),
            FileFormat::new(Kind::Resolved, 2, 10),
        ] {
            assert_eq!(format.to_string().parse(), Ok(format));
        }
    }

    #[test]
    fn test_file_format_minor_is_optional() {
        for (input, expected) in [
            ("definition/1", FileFormat::new(Kind::Definition, 1, 0)),
            ("definition/2", FileFormat::new(Kind::Definition, 2, 0)),
            (
                "definition_manifest/2",
                FileFormat::new(Kind::DefinitionManifest, 2, 0),
            ),
            (
                "manifest/2",
                FileFormat::new(Kind::PublicationManifest, 2, 0),
            ),
            ("resolved/1", FileFormat::new(Kind::Resolved, 1, 0)),
            ("resolved/2", FileFormat::new(Kind::Resolved, 2, 0)),
        ] {
            assert_eq!(input.parse(), Ok(expected));
        }
    }

    #[test]
    fn test_written_file_formats() {
        for (format, expected) in [
            (FileFormat::DEFINITION_V1, "definition/1"),
            (FileFormat::DEFINITION_V2, "definition/2"),
            (
                FileFormat::DEFINITION_MANIFEST_V2,
                "definition_manifest/2.0",
            ),
            (FileFormat::PUBLICATION_MANIFEST_V2, "manifest/2.0"),
            (FileFormat::RESOLVED_V1, "resolved/1.0"),
            (FileFormat::RESOLVED_V2, "resolved/2.0"),
        ] {
            assert_eq!(format.to_string(), expected);
        }
    }

    #[test]
    fn test_known_file_format_literals_parse() {
        for (input, expected) in [
            ("definition/1.0", FileFormat::new(Kind::Definition, 1, 0)),
            ("definition/2.1", FileFormat::new(Kind::Definition, 2, 1)),
            (
                "definition_manifest/2.0",
                FileFormat::new(Kind::DefinitionManifest, 2, 0),
            ),
            (
                "manifest/2.0",
                FileFormat::new(Kind::PublicationManifest, 2, 0),
            ),
            ("resolved/1.0", FileFormat::new(Kind::Resolved, 1, 0)),
            ("resolved/2.0", FileFormat::new(Kind::Resolved, 2, 0)),
        ] {
            assert_eq!(input.parse(), Ok(expected));
        }
    }

    #[test]
    fn test_unknown_file_format_is_rejected() {
        for input in [
            "garbage/1.0.0",
            "resolved",
            "resolved/",
            "resolved/2.x",
            "resolved/2.-1",
            "resolved/2.+1",
            "resolved/+2",
            "resolved/2.",
            "resolved/3",
            "resolved/20",
            "resolved/02",
            "definition/01",
            "definition/2.01",
            "resolved/2.00",
            "resolved/2.1.0",
            "manifest/1.0",
            "definition_manifest/1",
        ] {
            assert_eq!(
                input.parse::<FileFormat>(),
                Err(UnknownFileFormat(input.to_owned())),
                "expected '{input}' to be rejected"
            );
        }
    }
}
