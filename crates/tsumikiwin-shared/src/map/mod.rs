//! 接続図のデータ、変更の内容の計算、積み木の配置。

use crate::secrets::{secret_name, SECRET_DIR};

mod layout;
mod model;

pub use layout::*;
pub use model::*;
