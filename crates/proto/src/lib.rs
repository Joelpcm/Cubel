//! Messages generated from `proto/`, in binary and JSON.
//!
//! They are a crate of their own because they change little and are most of the
//! code to compile.

#![allow(clippy::all, clippy::pedantic)]

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/cubel.v1.rs"));
    include!(concat!(env!("OUT_DIR"), "/cubel.v1.serde.rs"));
}
