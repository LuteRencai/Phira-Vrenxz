//! [老 UI] 1.3.2 的整套页面。
//!
//! 与新版页面同名但放在 `page::legacy` 模块下，运行时由 `config.legacy_ui` 选择用哪套。
//! 老文件里的 `use super::{Page, SharedState, ...}` 在本模块内 `super` = `page::legacy`，
//! 所以这里把新版 `page.rs` 的公共定义再导出一次，老代码不用改。
//! 跨页面引用（`super::library` 之类）正好落到本模块的兄弟页面。

pub(crate) use crate::page::{
    load_font_with_cksum, set_bold_font, ChartItem, Illustration, NextPage, Page, SFader, SharedState,
    BOLD_FONT_CKSUM,
};

mod challenge;
mod event;
mod extension;
mod favorites;
mod home;
mod library;
mod message;
mod offset;
mod phigros_library;
mod replay_manager;
mod respack;
mod settings;

pub use challenge::ChallengePage;
pub use event::EventPage;
pub use extension::ExtensionPage;
pub use favorites::FavoritesPage;
pub use home::HomePage;
pub use library::{ExportInfo, LibraryPage};
pub use message::MessagePage;
pub use offset::OffsetPage;
pub use phigros_library::PhigrosLibraryPage;
pub use replay_manager::ReplayManager;
pub use respack::{ResPackItem, ResPackPage};
pub use settings::SettingsPage;
