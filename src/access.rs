//! What an account may do.

use crate::{
    connect::{Code, Error, Result},
    proto::Permission,
    rpc::{ActionType, ResourceType, SCOPES},
};

/// Every object.
pub const ALL: &str = "*";

/// Permissions of an account, those of its roles together.
#[derive(Clone, Debug, Default)]
pub struct Access(Vec<Permission>);

impl Access {
    pub fn new(mut permissions: Vec<Permission>) -> Self {
        permissions.sort_by(|a, b| (a.resource, a.action, &a.object_id).cmp(&(b.resource, b.action, &b.object_id)));
        permissions.dedup();
        Self(permissions)
    }

    pub fn permissions(&self) -> &[Permission] {
        &self.0
    }

    fn matching(&self, resource: i32, action: i32) -> impl Iterator<Item = &Permission> {
        self.0.iter().filter(move |own| [0, resource].contains(&own.resource) && [0, action].contains(&own.action))
    }

    /// Whether it may do something to an object, or to `ALL` of them.
    pub fn allows(&self, resource: ResourceType, action: ActionType, object: &str) -> bool {
        self.has(resource as i32, action as i32, object)
    }

    /// Whether it may do everything.
    pub fn is_administrator(&self) -> bool {
        self.allows(ResourceType::Unspecified, ActionType::Unspecified, ALL)
    }

    /// Whether it may do something to at least one object.
    pub fn allows_some(&self, resource: ResourceType, action: ActionType) -> bool {
        self.matching(resource as i32, action as i32).next().is_some()
    }

    fn has(&self, resource: i32, action: i32, object: &str) -> bool {
        self.matching(resource, action).any(|own| own.object_id == ALL || own.object_id == object)
    }

    /// Nobody gives, takes or changes what they do not have themselves: who
    /// only manages users cannot become an administrator.
    pub fn require_all(&self, permissions: &[Permission]) -> Result<()> {
        if permissions.iter().all(|other| self.has(other.resource, other.action, &other.object_id)) {
            Ok(())
        } else {
            Err(Error::new(Code::PermissionDenied, "that includes permissions that you do not have"))
        }
    }
}

/// Check permissions that somebody wrote. Without an object they are for all.
pub fn normalize(permissions: Vec<Permission>) -> Result<Vec<Permission>> {
    let wrong = |what: &str| Error::new(Code::InvalidArgument, what);
    let checked = permissions.into_iter().map(|mut permission| {
        let resource = ResourceType::try_from(permission.resource).map_err(|_| wrong("unknown resource"))?;
        ActionType::try_from(permission.action).map_err(|_| wrong("unknown action"))?;
        if permission.object_id.is_empty() {
            permission.object_id = ALL.into();
        } else if permission.object_id != ALL && !SCOPES.iter().any(|(scoped, _)| *scoped == resource) {
            return Err(wrong("that resource can only be granted as a whole"));
        }
        Ok(permission)
    });
    Ok(Access::new(checked.collect::<Result<_>>()?).0)
}

/// Permissions on every object.
pub fn on_all(resources: &[ResourceType], actions: &[ActionType]) -> Vec<Permission> {
    let pairs = resources.iter().flat_map(|resource| actions.iter().map(move |action| (*resource, *action)));
    pairs
        .map(|(resource, action)| Permission {
            resource: resource as i32,
            action: action as i32,
            object_id: ALL.into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ActionType::{Delete, Read, Start};
    use ResourceType::{Files, Servers, Users};

    fn permission(resource: ResourceType, action: ActionType, object: &str) -> Permission {
        Permission { resource: resource as i32, action: action as i32, object_id: object.into() }
    }

    #[test]
    fn an_object_is_not_all_of_them() {
        let access = Access::new(vec![permission(Servers, Read, "a"), permission(Files, ActionType::Unspecified, "*")]);
        assert!(access.allows(Servers, Read, "a") && !access.allows(Servers, Read, "b"));
        assert!(!access.allows(Servers, Read, ALL) && access.allows_some(Servers, Read));
        assert!(access.allows(Files, Delete, "b") && !access.allows_some(Servers, Start));
        assert!(access.require_all(&[permission(Servers, Read, "a"), permission(Files, Read, "b")]).is_ok());
        assert!(access.require_all(&[permission(Servers, Read, ALL)]).is_err());
        assert!(access.require_all(&[permission(Servers, ActionType::Unspecified, "a")]).is_err());
        assert!(access.require_all(&[permission(ResourceType::Unspecified, Read, "a")]).is_err());
    }

    #[test]
    fn refuses_permissions_that_mean_nothing() {
        let kept = normalize(vec![permission(Servers, Read, ""), permission(Servers, Read, "*")]).unwrap();
        assert_eq!(kept, [permission(Servers, Read, "*")]);
        assert!(normalize(vec![permission(Users, Read, "somebody")]).is_err());
        assert!(normalize(vec![Permission { resource: 99, ..Default::default() }]).is_err());
    }
}
