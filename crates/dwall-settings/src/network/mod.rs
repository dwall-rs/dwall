//! Network layer: HTTP client, download progress/task tracking, mirror resolution.

mod client;
mod mirror;
pub mod progress;
pub mod tasks;
#[cfg(test)]
pub(crate) mod testing;

pub use client::{DownloadValidator, HttpClient};
pub use mirror::MirrorUrlResolver;
pub(crate) use mirror::{
    github_release_asset_url, mirror_template_is_https, template_serves_release_assets,
};
