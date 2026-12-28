//! Messages and methods generated from `proto/`.
//!
//! They are a crate of their own because they change little and are most of the
//! code to compile.

#![allow(clippy::all, clippy::pedantic)]

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/cubel.v1.rs"));
    include!(concat!(env!("OUT_DIR"), "/cubel.v1.serde.rs"));
}

pub use pbjson_types::Timestamp;

/// The API as OpenAPI describes it.
pub const OPENAPI: &str = include_str!(concat!(env!("OUT_DIR"), "/openapi.json"));

pub mod options {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/cubel.options.v1.rs"));
        include!(concat!(env!("OUT_DIR"), "/cubel.options.v1.serde.rs"));
    }
}

/// What the program inside each container tells the panel.
pub mod agent {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/cubel.agent.v1.rs"));
        include!(concat!(env!("OUT_DIR"), "/cubel.agent.v1.serde.rs"));
    }
}

/// The methods of the API, one type for each.
pub mod rpc {
    pub use crate::options::v1::{ActionType, ObjectScope, ResourceType};
    use crate::v1;
    use prost::Message;
    use serde::{Serialize, de::DeserializeOwned};

    /// Who may call a method.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Rule {
        /// Anybody, also without an account.
        Public,
        /// Anybody who signed in.
        Session,
        /// Those with a permission.
        Needs {
            resource: ResourceType,
            action: ActionType,
            /// What the object of the request is, when it is not the one that
            /// permissions name.
            scope: ObjectScope,
            /// The answer lists objects: those with the permission for some of
            /// them may call it, and it must leave out the rest.
            collection: bool,
        },
    }

    pub trait Body: Message + Default + Serialize + DeserializeOwned + 'static {}
    impl<T: Message + Default + Serialize + DeserializeOwned + 'static> Body for T {}

    pub trait Call: 'static {
        const PATH: &str;
        const RULE: Rule;
        type Request: Body;
        type Answer: Body;
        /// The id of the object that the request acts on, empty if none.
        fn object(request: &Self::Request) -> &str;
    }

    include!(concat!(env!("OUT_DIR"), "/rpc.rs"));
}

/// What the protocol says about the settings of a server and about the loaders.
pub mod meta {
    use crate::{options::v1::ModLoaderCategory, v1::ModLoader};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Text,
        Number,
        Flag,
    }

    #[derive(Debug)]
    pub struct Setting {
        pub key: &'static str,
        pub kind: Kind,
        pub env: &'static str,
        /// Its name in `server.properties`, empty if it is not there.
        pub prop: &'static str,
        pub default: &'static str,
        pub description: &'static str,
        pub input: &'static str,
        pub label: &'static str,
        pub category: &'static str,
        /// The panel decides it.
        pub system: bool,
        pub required: bool,
        /// Forgotten after the server starts.
        pub ephemeral: bool,
        pub choices: &'static [&'static str],
    }

    #[derive(Debug)]
    pub struct Loader {
        pub loader: ModLoader,
        pub name: &'static str,
        pub label: &'static str,
        pub description: &'static str,
        pub category: ModLoaderCategory,
        /// Where its mods or plugins go, empty if it has none.
        pub folder: &'static str,
    }

    include!(concat!(env!("OUT_DIR"), "/meta.rs"));
}
