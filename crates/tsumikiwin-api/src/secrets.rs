//! 複数のコンテナで共有するシークレット。
//!
//! 1 件を 1 つのボリューム（`tsw-secret-<名前>`）に入れ、使うコンテナに `/run/secrets/<名前>` として読み取り専用で渡す。
//! 値は TsumikiWin には保存しない。利用者の wslc の中だけにあり、API からは書けるが読めない。

use crate::handlers::{audit, exec, op_response};
use crate::http::{ApiError, Authed};
use crate::map::{first_name, first_object, quiet};
use crate::recreate::from_inspect;
use crate::session::Session;
use crate::AppState;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use wslc_commands::{self as c, SecretText};
use wslc_model::{parse_list, ContainerSummary, NamedResource, ParseError};
use wslc_runner::CommandResult;

type St = State<Arc<AppState>>;
type R<T = Response> = Result<T, ApiError>;

/// 一覧を取り出す。`wslc` の失敗と解析の失敗はエラーにする（「無い」と取り違えないため）。
pub(crate) fn listed<T>(r: &CommandResult, parse: impl Fn(&str) -> Result<Vec<T>, ParseError>) -> R<Vec<T>> {
    if !r.outcome.is_ok() {
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, format!("一覧を取得できません: {}", r.stderr.trim())));
    }
    parse(&r.stdout).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("wslc の出力を解析できません: {e}")))
}

async fn names(state: &AppState, s: &Session) -> R<Vec<String>> {
    let volumes: Vec<NamedResource> = listed(&exec(state, s, c::volume_list()).await?, parse_list)?;
    Ok(volumes.iter().filter_map(|v| c::secret_name(&v.name)).map(String::from).collect())
}

/// `--volume` に指定したシークレットの検査。
///
/// - 置き場所は決まった形に限る。書き込める形でマウントすると、1 つのコンテナからほかのコンテナの秘密を書き換えられる
/// - 登録されているか。無いまま作ると、空のボリュームが作られて値の無いコンテナになる。
pub(crate) async fn require(state: &AppState, s: &Session, volumes: &[String]) -> R<()> {
    let want: Vec<&str> = volumes.iter().filter_map(|v| c::secret_name(v)).collect();
    if want.is_empty() {
        return Ok(());
    }
    for v in volumes {
        if let Some(n) = c::secret_name(v) {
            let mount = c::secret_mount(n)?;
            if *v != mount {
                return Err(ApiError::bad(format!(
                    "シークレット {n} のボリュームは {mount} と指定してください（場所の変更と書き込みはできません）"
                )));
            }
        }
    }
    let have = names(state, s).await?;
    let missing: Vec<&str> = want.into_iter().filter(|w| !have.iter().any(|h| h == w)).collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(ApiError::bad(format!("シークレット {} がありません。「シークレット」の画面で作成してください", missing.join(", "))))
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// 名前だけを返す（コンテナごとの `inspect` をしない）
    #[serde(default)]
    names: bool,
}

pub async fn list(State(state): St, Authed(s): Authed, Query(q): Query<ListQuery>) -> R {
    let names = names(&state, &s).await?;
    if q.names || names.is_empty() {
        let list: Vec<Value> = names.iter().map(|n| json!({ "name": n, "used_by": [] })).collect();
        return Ok(Json(json!({ "secrets": list, "incomplete": false })).into_response());
    }
    let containers: Vec<ContainerSummary> = listed(&exec(&state, &s, c::container_list(true)).await?, parse_list)?;
    // 件数が多く、環境変数の値も含むため、コンソールには記録しない
    let details: Vec<Option<Value>> =
        join_all(containers.iter().map(|x| async { first_object(quiet(&state, &s, c::container_inspect(&x.id).ok()?).await?) })).await;
    let volumes: Vec<Vec<String>> = details.iter().map(|v| v.as_ref().map(|v| from_inspect(v).0.volumes).unwrap_or_default()).collect();
    let list: Vec<Value> = names
        .iter()
        .map(|n| {
            let used: Vec<Value> = containers
                .iter()
                .zip(&volumes)
                .filter(|(_, v)| v.iter().any(|x| c::secret_name(x) == Some(n)))
                .map(|(x, _)| json!({ "id": x.id, "name": first_name(x), "running": x.is_running() }))
                .collect();
            json!({ "name": n, "used_by": used })
        })
        .collect();
    Ok(Json(json!({ "secrets": list, "incomplete": details.iter().any(Option::is_none) })).into_response())
}

#[derive(Deserialize)]
pub struct SecretBody {
    name: String,
    value: SecretText,
    /// 補助コンテナのイメージ（空なら既定）
    #[serde(default)]
    image: String,
}

impl SecretBody {
    fn write(&self) -> Result<c::WslcCommand, c::CommandError> {
        let image = Some(self.image.trim()).filter(|i| !i.is_empty()).unwrap_or(c::HELPER_IMAGE);
        c::secret_write(&self.name, &self.value, image)
    }
}

pub async fn create(State(state): St, Authed(s): Authed, Json(b): Json<SecretBody>) -> R {
    let write = b.write()?;
    let volume = c::secret_volume(&b.name)?;
    if names(&state, &s).await?.contains(&b.name) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("シークレット {} は既にあります。値を変えるには、一覧の「値を変更」を使ってください", b.name),
        ));
    }
    let made = exec(&state, &s, c::volume_create(&volume)?).await?;
    let r = if made.outcome.is_ok() {
        let r = exec(&state, &s, write).await?;
        if !r.outcome.is_ok() {
            // 値の無いシークレットを一覧に残さない
            let _ = exec(&state, &s, c::volume_remove(std::slice::from_ref(&volume))?).await;
        }
        r
    } else {
        made
    };
    audit(&state, &s, "secret create", &b.name, r.outcome.as_str());
    Ok(op_response(&r, None))
}

/// 値を置き換える。使用中のコンテナにも、作り直さずに新しい値が見える。
pub async fn update(State(state): St, Authed(s): Authed, Json(b): Json<SecretBody>) -> R {
    let write = b.write()?;
    if !names(&state, &s).await?.contains(&b.name) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, format!("シークレット {} がありません", b.name)));
    }
    let r = exec(&state, &s, write).await?;
    audit(&state, &s, "secret update", &b.name, r.outcome.as_str());
    Ok(op_response(&r, None))
}

#[derive(Deserialize)]
pub struct NameBody {
    name: String,
}

/// 使用中のものは `wslc` が断る。
pub async fn remove(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    let r = exec(&state, &s, c::volume_remove(&[c::secret_volume(&b.name)?])?).await?;
    audit(&state, &s, "secret delete", &b.name, r.outcome.as_str());
    Ok(op_response(&r, None))
}
