//! Parameters and placeholders shared by the translation paths: the HANA read path's
//! `$$NAME$$` and `?` handling (`protect`, `bind`) and the placement of `?` in a
//! generated statement ([`place`]).

#[cfg(feature = "sqlrender")]
pub(crate) mod bind;
pub(crate) mod place;
#[cfg(feature = "sqlrender")]
pub(crate) mod protect;
