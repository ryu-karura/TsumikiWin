//! コンテナの作成の「見本」。Compose の代わりに、複数のコンテナの設定を 1 件ずつ選んで作る。

use serde_json::{json, Value};

pub(crate) struct Sample {
    pub id: &'static str,
    pub label: &'static str,
    /// 作成の前後に利用者が行うこと
    pub steps: &'static [&'static str],
    spec: fn() -> Value,
}

impl Sample {
    pub fn spec(&self) -> Value {
        (self.spec)()
    }
}

pub(crate) fn find(id: &str) -> Option<&'static Sample> {
    SAMPLES.iter().find(|s| s.id == id)
}

/// RedmineDocker の `compose.dev.yaml` と同じ構成。シークレットのパスだけは、共通のシークレットの置き場所（末尾が `/value`）にする。
pub(crate) const SAMPLES: &[Sample] = &[
    Sample {
        id: "redmine-db",
        label: "Redmine 1/2：データベース（redmine-db）",
        steps: &[
            "RedmineDocker を git clone -c core.autocrlf=false で取得します（改行が CRLF に変わると、コンテナが起動しません）。",
            "「イメージ」で containers\\redmine-db をビルドします。Dockerfile は Containerfile、タグは localhost/redmine-db:18-3.6。",
            "「ネットワーク」で redmine-net を、「ボリューム」で redmine_pgdata を作成します。",
            "「シークレット」で db_password を登録します（英数字 24 文字など。末尾に改行を入れない）。",
            "この画面の「作成のみ」で作成し、「接続図」の「設定を変更」で redmine-net に接続してから起動します。",
        ],
        spec: || {
            json!({
                "image": "localhost/redmine-db:18-3.6",
                "name": "redmine-db",
                "volumes": ["redmine_pgdata:/var/lib/postgresql", "tsw-secret-db_password:/run/secrets/db_password:ro"],
                "env": ["POSTGRES_DB=redmine", "POSTGRES_USER=redmine", "POSTGRES_PASSWORD_FILE=/run/secrets/db_password/value"],
                "restart": "always",
            })
        },
    },
    Sample {
        id: "redmine-web",
        label: "Redmine 2/2：Web（redmine-web）",
        steps: &[
            "先に「Redmine 1/2」の redmine-db を作成し、redmine-net に接続して起動しておきます。",
            "「イメージ」で containers\\redmine-web をビルドします。Dockerfile は Containerfile.v7、タグは localhost/redmine-web:7.0.4。",
            "「ボリューム」で redmine_web_files を作成し、「シークレット」で secret_key_base を登録します（16 進数 128 文字。末尾に改行を入れない）。",
            "この画面の「作成のみ」で作成し、「接続図」の「設定を変更」で redmine-net に接続してから起動します。",
            "初回はデータベースの準備に時間がかかります。ログで起動を確かめ、http://localhost:8080/redmine/ を開きます（初期ログインは admin / admin。すぐに変更してください）。",
        ],
        spec: || {
            json!({
                "image": "localhost/redmine-web:7.0.4",
                "name": "redmine-web",
                "ports": ["127.0.0.1:8080:80"],
                "volumes": [
                    "redmine_web_files:/usr/src/redmine/files",
                    "tsw-secret-db_password:/run/secrets/db_password:ro",
                    "tsw-secret-secret_key_base:/run/secrets/secret_key_base:ro",
                ],
                "env": [
                    "TZ=Asia/Tokyo",
                    "RAILS_RELATIVE_URL_ROOT=/redmine",
                    "RUBY_YJIT_ENABLE=1",
                    "REDMINE_WEB_SERVER=passenger",
                    "REDMINE_DB_HOST=redmine-db",
                    "REDMINE_DB_NAME=redmine",
                    "REDMINE_DB_USER=redmine",
                    "REDMINE_DB_PASSWORD_FILE=/run/secrets/db_password/value",
                    "REDMINE_SECRET_KEY_BASE_FILE=/run/secrets/secret_key_base/value",
                    "REDMINE_PLUGINS_MIGRATE=1",
                    "REDMINE_LOAD_DEFAULT_DATA=1",
                    "REDMINE_DEFAULT_DATA_LANG=ja",
                ],
                "restart": "always",
            })
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{secret_name, SECRET_DIR};

    /// 環境変数で指すシークレットのファイルが、同じ見本のボリュームでマウントされている。
    #[test]
    fn secret_files_are_mounted() {
        for s in SAMPLES {
            let spec = s.spec();
            let list = |k: &str| spec[k].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>();
            let volumes = list("volumes");
            let mut want: Vec<String> = list("env")
                .iter()
                .filter_map(|e| e.split_once("_FILE=")?.1.strip_prefix(&format!("{SECRET_DIR}/"))?.strip_suffix("/value").map(String::from))
                .collect();
            let mut got: Vec<String> = volumes.iter().filter_map(|v| secret_name(v).map(String::from)).collect();
            want.sort();
            got.sort();
            assert!(!want.is_empty());
            assert_eq!(want, got, "{}", s.id);
            for n in got {
                assert!(volumes.contains(&format!("tsw-secret-{n}:{SECRET_DIR}/{n}:ro")));
            }
        }
    }
}
