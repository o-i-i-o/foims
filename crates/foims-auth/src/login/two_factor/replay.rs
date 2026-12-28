//! TOTP 已用码的短期原子占位，防止同窗口重放。

use uuid::Uuid;

/// TOTP 已用码存储：保留每个用户最近 N 个已用码。
/// 仅记录最后 1 个码时，skew=1 窗口允许的相邻窗口历史码可重放（A-6）；
/// 保留 3 个覆盖 ±1 个 30s 窗口的全部合法码。
type TotpReplayStore =
    std::sync::Mutex<std::collections::HashMap<Uuid, Vec<(String, std::time::Instant)>>>;
static TOTP_REPLAY_STORE: std::sync::OnceLock<TotpReplayStore> = std::sync::OnceLock::new();

/// 每用户保留的已用码数量（覆盖 skew=1 的相邻窗口）
const TOTP_REPLAY_KEEP: usize = 3;

const TOTP_REPLAY_TTL: std::time::Duration = std::time::Duration::from_secs(120);

fn totp_replay_store() -> &'static TotpReplayStore {
    TOTP_REPLAY_STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 原子占位一个 TOTP 码：未被使用则登记并返回 true，TTL 内已使用则返回 false。
/// 「先占位、后校验、失败回滚」替代旧的「检查→异步校验→记录」三步，
/// 消除并发请求携带同一验证码时同时通过重放检查的竞态窗口。
pub(super) fn claim_totp_code(user_id: Uuid, code: &str) -> bool {
    let store = totp_replay_store();
    let mut map = store.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(user_id).or_default();
    // 先按 TTL 清理过期项，再查重与登记
    entry.retain(|(_, used_at)| used_at.elapsed() < TOTP_REPLAY_TTL);
    if entry.iter().any(|(used_code, _)| used_code == code) {
        return false;
    }
    entry.push((code.to_string(), std::time::Instant::now()));
    if entry.len() > TOTP_REPLAY_KEEP {
        let drop_count = entry.len() - TOTP_REPLAY_KEEP;
        entry.drain(0..drop_count);
    }
    true
}

/// 回滚占位：TOTP 校验失败时释放该码，避免占位语义误伤用户的合法重试
pub(super) fn release_totp_code(user_id: Uuid, code: &str) {
    let store = totp_replay_store();
    let mut map = store.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&user_id) {
        entry.retain(|(used_code, _)| used_code != code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::login::{ChallengeSource, challenge};
    use totp_rs::{Algorithm, Builder, Secret};

    fn uid() -> Uuid {
        Uuid::new_v4()
    }

    #[test]
    fn 错误_totp_后_challenge_可重试且成功消费后不可重放() {
        let user_id = uid();
        let sources = [ChallengeSource::EmailCode];
        let token = challenge::issue(user_id, ChallengeSource::EmailCode)
            .unwrap_or_else(|| panic!("测试 challenge 应签发成功"));

        let secret = Secret::from([7u8; 32]);
        let totp = Builder::new()
            .with_algorithm(Algorithm::SHA1)
            .with_digits(6)
            .with_skew(1)
            .with_step_duration(30)
            .with_secret(secret)
            .build()
            .unwrap_or_else(|error| panic!("测试 TOTP 应构建成功: {error}"));
        let valid_code = totp.generate_current().to_string();
        let wrong_code = if valid_code == "000000" {
            "000001"
        } else {
            "000000"
        };
        assert_ne!(wrong_code, valid_code);
        assert!(totp.check_current(wrong_code).is_none());

        // 与 handler 相同：第二因素失败只回滚 TOTP 占位，不消费 challenge。
        release_totp_code(user_id, wrong_code);
        assert_eq!(
            challenge::peek(&token, Some(user_id), &sources),
            Some(user_id)
        );

        // 第二因素成功后才原子消费；同一 challenge 不能再次使用。
        assert!(totp.check_current(&valid_code).is_some());
        assert_eq!(
            challenge::claim(&token, Some(user_id), &sources),
            Some(user_id)
        );
        assert!(challenge::peek(&token, Some(user_id), &sources).is_none());
        assert!(challenge::claim(&token, Some(user_id), &sources).is_none());
    }

    #[test]
    fn 首次占位成功且同窗口重复占位判定为重放() {
        let id = uid();
        assert!(claim_totp_code(id, "111111"));
        // 同一 TTL 窗口内重复使用同一码：判定为重放，拒绝
        assert!(!claim_totp_code(id, "111111"));
    }

    #[test]
    fn 不同码互不影响() {
        let id = uid();
        assert!(claim_totp_code(id, "111111"));
        assert!(claim_totp_code(id, "222222"));
        assert!(claim_totp_code(id, "333333"));
    }

    #[test]
    fn 校验失败回滚后同码可重新占位() {
        let id = uid();
        assert!(claim_totp_code(id, "999999"));
        release_totp_code(id, "999999");
        assert!(claim_totp_code(id, "999999"));
    }

    #[test]
    fn 超出保留上限后最旧码被驱逐可重新占位() {
        let id = uid();
        for code in ["1", "2", "3"] {
            assert!(claim_totp_code(id, code));
        }
        // 第 4 个码挤占，触发 drain 移除最旧的 "1"
        assert!(claim_totp_code(id, "4"));
        // "1" 已不在窗口内，重新占位应成功
        assert!(claim_totp_code(id, "1"));
    }

    #[test]
    fn 用户之间重放记录相互隔离() {
        let a = uid();
        let b = uid();
        assert!(claim_totp_code(a, "555555"));
        // 另一用户的同码不受 a 的占位影响
        assert!(claim_totp_code(b, "555555"));
    }
}
