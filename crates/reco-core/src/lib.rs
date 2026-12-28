//! Общие правила Reco, которые не зависят от ОС.

pub mod calendar;
pub mod call;
pub mod detect;
pub mod files;
pub mod follow;
pub mod journal;
pub mod library;
pub mod live;
pub mod models;
pub mod opus_file;
pub mod parts;
pub mod pause;
pub mod people;
pub mod seam;
pub mod settings;
pub mod silence;
pub mod speech;
pub mod stages;
pub mod stretch;
pub mod summary;
pub mod talk;
pub mod timeline;
pub mod topic;
pub mod update;

/// Частота дорожек. Её ждут модели распознавания, для речи её достаточно.
pub const RATE: u32 = 16_000;

/// Единица времени Windows Audio: 100 нс.
pub const TICKS_PER_SEC: i64 = 10_000_000;
