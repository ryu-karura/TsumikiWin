//! コンテナの再起動ポリシーと、`wslc` などが再起動した回数（`docs/RUNTIME.md` 6 章）。

use serde::{Deserialize, Serialize};

pub const ON_FAILURE: &str = "on-failure";
/// 画面で選べるポリシー。
pub const POLICIES: [&str; 4] = ["no", "always", ON_FAILURE, "unless-stopped"];

/// コンテナの `inspect` で見た、再起動の状態。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Restarts {
    /// `no`・`always`・`unless-stopped`・`on-failure`・`on-failure:<回数>`
    pub policy: String,
    /// 起動し直すと 0 に戻る
    pub count: u64,
    pub running: bool,
    pub exit: i64,
    /// 最後に起動した時刻（`inspect` の文字列のまま。同じかどうかだけを見る）
    pub started: String,
}

/// 前に見たときからの変化。
#[derive(Debug, Default, PartialEq)]
pub struct News {
    /// 増えた再起動の回数
    pub added: u64,
    /// 上限に達して中止した
    pub gave_up: bool,
}

impl Restarts {
    /// 上限の回数まで再起動した後に、異常終了したまま止まっている。
    pub fn gave_up(&self) -> bool {
        let max = split(&self.policy).1.parse().unwrap_or(0);
        max > 0 && self.count >= max && !self.running && self.exit != 0
    }

    /// 前に見た状態（初めてなら `None`）と比べる。
    pub fn since(&self, before: Option<&Restarts>) -> News {
        let Some(b) = before else { return News { added: self.count, gave_up: self.gave_up() } };
        let same_start = self.started == b.started;
        let added = match self.count.checked_sub(b.count) {
            // 回数が同じでも、起動した時刻が違えば、0 に戻ってから数え直されている
            Some(0) if !same_start => self.count,
            Some(n) => n,
            None => self.count,
        };
        News { added, gave_up: self.gave_up() && !(same_start && b.gave_up()) }
    }

    /// 画面に出す回数の説明。再起動していなければ `None`。
    pub fn text(&self) -> Option<String> {
        let n = self.count;
        if n == 0 {
            None
        } else if self.gave_up() {
            Some(format!("{n} 回再起動した後、中止（終了コード {}）", self.exit))
        } else if self.running {
            Some(format!("{n} 回再起動"))
        } else {
            Some(format!("{n} 回再起動した後、停止中"))
        }
    }
}

/// `on-failure:3` を `("on-failure", "3")` に分ける。回数が無ければ空。
pub fn split(policy: &str) -> (&str, &str) {
    policy.split_once(':').unwrap_or((policy, ""))
}

/// ポリシーの種類と上限の回数をつなぐ。回数は `on-failure` だけに付ける。
pub fn join(kind: &str, max: &str) -> String {
    let max = max.trim();
    if kind == ON_FAILURE && !max.is_empty() {
        format!("{kind}:{max}")
    } else {
        kind.to_string()
    }
}

/// 上限の回数として正しいか（空は、制限なし）。
pub fn valid_max(max: &str) -> bool {
    max.is_empty() || max.parse::<u32>().is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(policy: &str, count: u64, exit: i64, started: &str) -> Restarts {
        Restarts { policy: policy.into(), count, running: exit == 0, exit, started: started.into() }
    }

    #[test]
    fn only_new_restarts_are_reported() {
        let p = "on-failure:3";
        let news = |a: &Restarts, b: &Restarts| {
            let n = b.since(Some(a));
            (n.added, n.gave_up)
        };
        assert_eq!(seen(p, 2, 0, "a").since(None), News { added: 2, gave_up: false });
        assert_eq!(news(&seen(p, 1, 0, "a"), &seen(p, 3, 1, "b")), (2, true));
        // 中止は 1 回だけ知らせる
        assert_eq!(news(&seen(p, 3, 1, "b"), &seen(p, 3, 1, "b")), (0, false));
        // 起動し直すと 0 に戻る。同じ回数でまた中止したときも知らせる
        assert_eq!(news(&seen(p, 3, 1, "b"), &seen(p, 0, 0, "c")), (0, false));
        assert_eq!(news(&seen(p, 3, 1, "b"), &seen(p, 1, 0, "d")), (1, false));
        assert_eq!(news(&seen(p, 3, 1, "b"), &seen(p, 3, 1, "e")), (3, true));
    }

    #[test]
    fn giving_up_needs_a_limit_and_a_failure() {
        assert!(seen("on-failure:3", 3, 1, "").gave_up());
        assert!(!seen("on-failure:3", 2, 137, "").gave_up());
        assert!(!seen("on-failure", 9, 1, "").gave_up() && !seen("always", 9, 1, "").gave_up());
        assert!(!seen("on-failure:3", 3, 0, "").gave_up());
    }

    #[test]
    fn limit_is_only_for_on_failure() {
        assert_eq!((split("on-failure:3"), split("always")), (("on-failure", "3"), ("always", "")));
        assert_eq!(
            (join(ON_FAILURE, " 5 "), join(ON_FAILURE, ""), join("always", "5")),
            ("on-failure:5".into(), "on-failure".into(), "always".into())
        );
        assert!(valid_max("") && valid_max("3") && !valid_max("0") && !valid_max("x"));
    }
}
