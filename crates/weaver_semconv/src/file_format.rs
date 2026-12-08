// SPDX-License-Identifier: Apache-2.0

//! Weaver file format identifiers

/// Supported weaver file formats
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    /// v1 semantic convention definition file (`definition/1`)
    DefinitionV1,
    /// v2 semantic convention definition file (`definition/2`)
    DefinitionV2,
    /// v2 manifest definition file (`definition_manifest/2.0`)
    DefinitionManifestV2,
    /// v2 manifest publication file (`manifest/2.0`)
    PublicationManifestV2,
    /// v1 resolved registry (`resolved/1.0`)
    ResolvedRegistryV1,
    /// v2 resolved registry (`resolved/2.0`)
    ResolvedRegistryV2,
}

impl FileFormat {
    /// Returns the `file_format` string as it appears in files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DefinitionV1 => "definition/1",
            Self::DefinitionV2 => "definition/2",
            Self::DefinitionManifestV2 => "definition_manifest/2.0",
            Self::PublicationManifestV2 => "manifest/2.0",
            Self::ResolvedRegistryV1 => "resolved/1.0",
            Self::ResolvedRegistryV2 => "resolved/2.0",
        }
    }
}
