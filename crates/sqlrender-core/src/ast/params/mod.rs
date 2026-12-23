//! Parameters and placeholders shared by the translation paths: HANA input's `$$NAME$$` and
//! `?` handling (`protect`, for the read path and `Exact` mode; `bind`, the read path's) and
//! the placement of `?` in a generated statement ([`place`]).

#[cfg(feature = "sqlrender")]
pub(crate) mod bind;
pub(crate) mod place;
pub(crate) mod protect;
