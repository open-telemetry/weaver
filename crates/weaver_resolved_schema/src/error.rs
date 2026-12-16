// SPDX-License-Identifier: Apache-2.0

//! Error types and utilities.

use serde::{Deserialize, Serialize};

use crate::error::Error::{
    AttributeNotFound, CompoundError, EntityAssociationConvertedToAttributeGroup,
    EntityAssociationNotFound, EntityMissingIdentity, EventNameNotFound, InvalidSchemaUrl,
    MissingMetricField, RefinementBaseNotFound, SpanLinkAttributeNotFound, SpanLinkTargetNotFound,
};
use crate::v1::attribute::AttributeRef;

/// Errors emitted by this crate.
#[derive(thiserror::Error, Debug, Clone, Deserialize, Serialize)]
pub enum Error {
    /// An entity has no identifying attributes in V2 schema.
    #[error("Entity {group_id}{} has no identity attributes. Add at least one identifying attribute before converting to V2 schema.",
        .provenance.as_ref().map(|p| format!(" (defined in {p})")).unwrap_or_default())]
    EntityMissingIdentity {
        /// Group id.
        group_id: String,
        /// Where the entity is defined, which names the registry to fix when
        /// it comes from a dependency.
        provenance: Option<weaver_semconv::provenance::Provenance>,
    },

    /// Attribute reference not found in the catalog.
    #[error("Attribute reference {attr_ref} (group: {group_id}) not found in the catalog")]
    AttributeNotFound {
        /// Group id.
        group_id: String,
        /// Attribute reference.
        attr_ref: AttributeRef,
    },

    /// Event name does not exist on an event group in V1 schema.
    #[error("Event name not found on group: {group_id}.  This is not supported in V2 schema!")]
    EventNameNotFound {
        /// Group id.
        group_id: String,
    },

    /// A refinement group does not reference the base group it extends.
    #[error("Refinement group {group_id} does not reference a base group to extend. This is not supported in V2 schema!")]
    RefinementBaseNotFound {
        /// Group id.
        group_id: String,
    },

    /// An entity association names an entity that nothing in scope defines.
    #[error("Group {group_id} is associated with entity {entity_type}, which neither this registry nor any of its dependencies defines")]
    EntityAssociationNotFound {
        /// Group id.
        group_id: String,
        /// The entity type that nothing defines.
        entity_type: String,
    },

    /// An entity association names an entity that was converted to an attribute group because it had no identifying attributes.
    #[error("Group {group_id} is associated with entity {entity_type}, which was converted to an attribute group because it has no identifying attributes. Add at least one `role: identifying` attribute to `entity.{entity_type}` or upgrade the dependency (e.g. semconv 1.44+).")]
    EntityAssociationConvertedToAttributeGroup {
        /// Group id.
        group_id: String,
        /// The entity type that was converted.
        entity_type: String,
    },

    /// Cannot convert from V1 to V2 schema due to invalid schema URL.
    #[error("Failed to convert from V1 to V2 schema, invalid schema URL: {url}, error: {error}")]
    InvalidSchemaUrl {
        /// The invalid schema URL.
        url: String,

        /// The error message from the URL validation.
        error: String,
    },

    /// A required metric field (instrument, metric_name, or unit) is missing on a metric group in V1 schema.
    #[error("Metric field '{field}' not found on group: {group_id}. This is not supported in V2 schema!")]
    MissingMetricField {
        /// Group id.
        group_id: String,
        /// Field name.
        field: &'static str,
    },

    /// A span link references a span type that does not exist in the registry.
    #[error("Span '{link_ref}' (linked by {group_id}) not found among span definitions")]
    SpanLinkTargetNotFound {
        /// Group id of the span declaring the link.
        group_id: String,
        /// The link's target span type.
        link_ref: String,
    },

    /// A span link attribute is missing from the catalog.
    #[error("Attribute '{attribute}' on the link to '{link_ref}' (group: {group_id}) not found in the catalog")]
    SpanLinkAttributeNotFound {
        /// Group id of the span declaring the link.
        group_id: String,
        /// The link's target span type.
        link_ref: String,
        /// The attribute name the link references.
        attribute: String,
    },

    /// A generic container for multiple errors, rendered one per line.
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    CompoundError(Vec<Error>),
}

/// Handles a list of errors and returns a compound error if the list is not
/// empty or () if the list is empty.
pub fn handle_errors(errors: Vec<Error>) -> Result<(), Error> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::compound_error(errors))
    }
}

impl Error {
    /// Creates a compound error from a list of errors.
    /// Note: All compound errors are flattened.
    #[must_use]
    pub fn compound_error(errors: Vec<Self>) -> Self {
        CompoundError(
            errors
                .into_iter()
                .flat_map(|e| match e {
                    CompoundError(errors) => errors,
                    e @ AttributeNotFound { .. } => vec![e],
                    e @ EventNameNotFound { .. } => vec![e],
                    e @ RefinementBaseNotFound { .. } => vec![e],
                    e @ EntityAssociationNotFound { .. } => vec![e],
                    e @ EntityAssociationConvertedToAttributeGroup { .. } => vec![e],
                    e @ EntityMissingIdentity { .. } => vec![e],
                    e @ InvalidSchemaUrl { .. } => vec![e],
                    e @ MissingMetricField { .. } => vec![e],
                    e @ SpanLinkTargetNotFound { .. } => vec![e],
                    e @ SpanLinkAttributeNotFound { .. } => vec![e],
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_handle_errors_empty() {
        assert!(handle_errors(vec![]).is_ok());
    }

    #[test]
    fn test_handle_errors_and_compound_error_flattening() {
        let err1 = AttributeNotFound {
            group_id: "http.client".to_owned(),
            attr_ref: AttributeRef(42),
        };
        let err2 = EventNameNotFound {
            group_id: "event.unnamed".to_owned(),
        };
        let err3 = RefinementBaseNotFound {
            group_id: "refinement.orphan".to_owned(),
        };
        let err4 = EntityAssociationNotFound {
            group_id: "span.db".to_owned(),
            entity_type: "db.instance".to_owned(),
        };
        let err5 = InvalidSchemaUrl {
            url: "invalid::url".to_owned(),
            error: "bad scheme".to_owned(),
        };

        // Format checks
        assert!(err1
            .to_string()
            .contains("Attribute reference AttributeRef(42) (group: http.client) not found"));
        assert!(err2
            .to_string()
            .contains("Event name not found on group: event.unnamed"));
        assert!(err3
            .to_string()
            .contains("Refinement group refinement.orphan does not reference a base group"));
        assert!(err4
            .to_string()
            .contains("Group span.db is associated with entity db.instance"));
        let err_converted = EntityAssociationConvertedToAttributeGroup {
            group_id: "metric.cicd.pipeline.run.active".to_owned(),
            entity_type: "cicd.pipeline".to_owned(),
        };
        assert!(err_converted
            .to_string()
            .contains("converted to an attribute group because it has no identifying attributes"));
        assert!(err5
            .to_string()
            .contains("invalid schema URL: invalid::url"));

        // Nested compound error flattening
        let nested = CompoundError(vec![err1, err2]);
        let compound = Error::compound_error(vec![nested, err3, err4, err5]);
        match compound {
            CompoundError(flat_errors) => {
                assert_eq!(flat_errors.len(), 5);
            }
            _ => panic!("Expected Error::CompoundError"),
        }

        let res = handle_errors(vec![EventNameNotFound {
            group_id: "group1".to_owned(),
        }]);
        assert!(res.is_err());
    }
}
