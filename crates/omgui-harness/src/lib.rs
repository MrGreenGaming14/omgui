pub mod account_support;
pub mod kit;
#[cfg(any(feature = "acp", feature = "claude", feature = "codex"))]
mod launch_review;
#[cfg(any(feature = "claude", feature = "codex"))]
mod target;
pub mod native;
#[cfg(any(feature = "claude", feature = "codex", feature = "omp"))]
pub mod plugins;
pub mod registry;

#[cfg(feature = "acp")]
pub mod acp;
#[cfg(feature = "acp")]
pub mod antigravity;
#[cfg(feature = "claude")]
pub mod claude;
#[cfg(feature = "codex")]
pub mod codex;
#[cfg(feature = "omp")]
pub mod omp;
#[cfg(feature = "omp2")]
pub mod omp2;
#[cfg(feature = "opencode")]
pub mod opencode;
#[cfg(feature = "testing")]
pub mod testing;
