//! Rakkan prototype: an invisible watermark, a content fingerprint and signed records that
//! together keep a photo's authorship and AI-training terms attached to it.

pub mod attacks;
pub mod credentials;
pub mod evidence;
pub mod fp;
pub mod layout;
pub mod ledger;
pub mod ops;
pub mod ots;
pub mod pack;
pub mod profile;
#[cfg(feature = "raw")]
pub mod raw;
pub mod record;
pub mod recovery;
pub mod registry_api;
#[cfg(feature = "sync")]
pub mod sync;
pub mod wm;
