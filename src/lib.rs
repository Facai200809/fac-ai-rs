pub mod agent;
pub mod cli;
pub mod shared;

#[cfg(feature = "gateway")]
pub mod gateway;

#[cfg(feature = "worker")]
pub mod worker;

// migration 引用 shared::db + shared::models，仅在 gateway / worker feature 下编译
#[cfg(any(feature = "gateway", feature = "worker"))]
pub mod migration;

#[cfg(test)]
mod test;
