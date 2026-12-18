//! Permanent resource bindings of an Installation (volumes).
use crate::{
    id::{OperationId, ResourceId},
    manifest::{Management, ResourceSpec, Storage},
    rule::RuleError,
    value::{LogicalName, ValueError},
};

/// The backend's identity of a created native object, opaque to the core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeIdentity(String);
impl std::fmt::Display for NativeIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::str::FromStr for NativeIdentity {
    type Err = ValueError;
    fn from_str(text: &str) -> Result<Self, ValueError> {
        Self::new(text)
    }
}
impl serde::Serialize for NativeIdentity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("NativeIdentity", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for NativeIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("NativeIdentity", deserializer)
    }
}
impl NativeIdentity {
    pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
        let value = value.into();
        if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
            return Err(ValueError::new(
                "native identity",
                "expected 1 to 1024 bytes without control characters",
            ));
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResourceState {
    /// Bound by a Commit; nothing native exists yet.
    Reserved,
    /// Prepare recorded its intent before asking the backend to create it.
    Creating {
        operation: OperationId,
    },
    Created {
        native: NativeIdentity,
    },
}

/// The persisted form of a [`Resource`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceRecord {
    pub id: ResourceId,
    pub name: LogicalName,
    pub spec: ResourceSpec,
    pub state: ResourceState,
}

/// A resource of an Installation. Never removed except with the Installation;
/// an existing name keeps its ID and its storage and management.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource(ResourceRecord);
impl Resource {
    pub(crate) fn reserve(id: ResourceId, name: LogicalName, spec: ResourceSpec) -> Self {
        Self(ResourceRecord {
            id,
            name,
            spec,
            state: ResourceState::Reserved,
        })
    }
    /// Every combination of fields is a valid resource; the Installation checks
    /// names and IDs across its resources.
    pub(crate) fn restore(record: ResourceRecord) -> Self {
        Self(record)
    }
    pub fn to_record(&self) -> ResourceRecord {
        self.0.clone()
    }
    pub fn id(&self) -> ResourceId {
        self.0.id
    }
    pub fn name(&self) -> &LogicalName {
        &self.0.name
    }
    pub fn storage(&self) -> &Storage {
        self.0.spec.storage()
    }
    pub fn management(&self) -> Management {
        self.0.spec.management()
    }
    pub fn state(&self) -> &ResourceState {
        &self.0.state
    }
    pub fn is_created(&self) -> bool {
        matches!(self.0.state, ResourceState::Created { .. })
    }
    pub(crate) fn spec(&self) -> &ResourceSpec {
        &self.0.spec
    }
    /// Reserved, or Creating by an interrupted operation, becomes Creating.
    pub(crate) fn begin_creation(&mut self, operation: OperationId) -> Result<(), RuleError> {
        match self.0.state {
            ResourceState::Reserved | ResourceState::Creating { .. } => {
                self.0.state = ResourceState::Creating { operation };
                Ok(())
            }
            ResourceState::Created { .. } => Err(RuleError::ResourceState(self.0.name.clone())),
        }
    }
    /// Only a resource whose creation intent is recorded becomes Created.
    pub(crate) fn record_created(&mut self, native: NativeIdentity) -> Result<(), RuleError> {
        match self.0.state {
            ResourceState::Creating { .. } => {
                self.0.state = ResourceState::Created { native };
                Ok(())
            }
            ResourceState::Reserved | ResourceState::Created { .. } => {
                Err(RuleError::ResourceState(self.0.name.clone()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_identities_are_bounded_text() {
        assert!(NativeIdentity::new("vsd-volume").is_ok());
        assert!(NativeIdentity::new("").is_err());
        assert!(NativeIdentity::new("a\nb").is_err());
    }
}
