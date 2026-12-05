//! 首因素成功后的短期 2FA 挑战。
//!
//! 密码、邮箱验证码与 SSO 首因素成功后，前端只持有随机 challenge，不再
//! 重提密码或复用已消费的 SSO 授权码。challenge 仅在本进程保存，消费时
//! 原子删除并绑定用户、来源与过期时间；多副本部署需后续改为共享存储。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use uuid::Uuid;

/// challenge 有效期：仅覆盖用户输入第二因素的短窗口。
const CHALLENGE_TTL: Duration = Duration::from_secs(300);
/// 进程内 challenge 容量上限，防止公开登录路径无限膨胀。
const MAX_CHALLENGES: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChallengeSource {
    /// 本地账户密码首因素。
    Password,
    /// 邮箱验证码首因素。
    EmailCode,
    /// SSO 授权码与 ID Token 首因素。
    Sso,
}

#[derive(Clone)]
struct ChallengeRecord {
    user_id: Uuid,
    source: ChallengeSource,
    expires_at: Instant,
}

#[derive(Default)]
struct ChallengeStore {
    records: HashMap<String, ChallengeRecord>,
}

impl ChallengeStore {
    fn issue_at(
        &mut self,
        user_id: Uuid,
        source: ChallengeSource,
        now: Instant,
        capacity: usize,
    ) -> Option<String> {
        self.records.retain(|_, record| record.expires_at > now);
        // 同一用户、同一来源只保留最新 challenge，避免重复首因素制造多条有效凭证。
        self.records
            .retain(|_, record| !(record.user_id == user_id && record.source == source));
        if self.records.len() >= capacity {
            return None;
        }
        let mut bytes = [0u8; 32];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
        let token = hex::encode(bytes);
        let key = foims_common::net::generate_token_hash(&token);
        // 哈希碰撞只可能是实现/随机源异常，此时拒绝签发，不能覆盖他人凭证。
        if self.records.contains_key(&key) {
            return None;
        }
        self.records.insert(
            key,
            ChallengeRecord {
                user_id,
                source,
                expires_at: now + CHALLENGE_TTL,
            },
        );
        Some(token)
    }

    fn peek_at(
        &self,
        token: &str,
        expected_user: Option<Uuid>,
        allowed_sources: &[ChallengeSource],
        now: Instant,
    ) -> Option<Uuid> {
        let key = foims_common::net::generate_token_hash(token);
        let record = self.records.get(&key)?;
        if record.expires_at <= now
            || expected_user.is_some_and(|user_id| user_id != record.user_id)
            || !allowed_sources.contains(&record.source)
        {
            return None;
        }
        Some(record.user_id)
    }

    fn claim_at(
        &mut self,
        token: &str,
        expected_user: Option<Uuid>,
        allowed_sources: &[ChallengeSource],
        now: Instant,
    ) -> Option<Uuid> {
        let key = foims_common::net::generate_token_hash(token);
        // 与 peek 使用同一套校验；锁内完成校验和删除，保证并发成功请求
        // 也只有一个能消费该 challenge。无效凭证不会被删除。
        let user_id = self.peek_at(token, expected_user, allowed_sources, now)?;
        self.records.remove(&key);
        Some(user_id)
    }

    fn cleanup_expired(&mut self, now: Instant) {
        self.records.retain(|_, record| record.expires_at > now);
    }
}

static CHALLENGE_STORE: OnceLock<Mutex<ChallengeStore>> = OnceLock::new();

fn challenge_store() -> &'static Mutex<ChallengeStore> {
    CHALLENGE_STORE.get_or_init(|| Mutex::new(ChallengeStore::default()))
}

/// 签发 challenge；容量耗尽时返回 None，不驱逐其他用户的有效凭证。
pub(crate) fn issue(user_id: Uuid, source: ChallengeSource) -> Option<String> {
    let mut store = challenge_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    store.issue_at(user_id, source, Instant::now(), MAX_CHALLENGES)
}

/// 第二因素校验前非消费式检查并绑定用户、来源；失败不删除，TTL 内可重试。
pub(crate) fn peek(
    token: &str,
    expected_user: Option<Uuid>,
    allowed_sources: &[ChallengeSource],
) -> Option<Uuid> {
    let store = challenge_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    store.peek_at(token, expected_user, allowed_sources, Instant::now())
}

/// 第二因素验证成功后原子消费；重放、过期、跨用户或来源不符均返回 None。
pub(crate) fn claim(
    token: &str,
    expected_user: Option<Uuid>,
    allowed_sources: &[ChallengeSource],
) -> Option<Uuid> {
    let mut store = challenge_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    store.claim_at(token, expected_user, allowed_sources, Instant::now())
}

/// 发码前校验 challenge 但不认领；最终登录仍以成功后的原子消费为准。
pub(crate) fn verify_for_sending(
    token: &str,
    user_id: Uuid,
    allowed_sources: &[ChallengeSource],
) -> bool {
    peek(token, Some(user_id), allowed_sources).is_some()
}

/// 定期清理过期记录，由现有认证维护任务调用。
pub(crate) fn cleanup_expired() {
    let mut store = challenge_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    store.cleanup_expired(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 过期_challenge_不可消费() {
        let mut store = ChallengeStore::default();
        let user_id = Uuid::new_v4();
        let now = Instant::now();
        let token = store
            .issue_at(user_id, ChallengeSource::EmailCode, now, 10)
            .unwrap_or_else(|| panic!("容量充足时应签发成功"));
        assert!(
            store
                .peek_at(
                    &token,
                    Some(user_id),
                    &[ChallengeSource::EmailCode],
                    now + CHALLENGE_TTL,
                )
                .is_none()
        );
        assert!(
            store
                .claim_at(
                    &token,
                    Some(user_id),
                    &[ChallengeSource::EmailCode],
                    now + CHALLENGE_TTL,
                )
                .is_none()
        );
    }

    #[test]
    fn challenge_绑定用户且跨用户消费不影响原凭证() {
        let mut store = ChallengeStore::default();
        let owner = Uuid::new_v4();
        let other = Uuid::new_v4();
        let now = Instant::now();
        let token = store
            .issue_at(owner, ChallengeSource::Sso, now, 10)
            .unwrap_or_else(|| panic!("应签发成功"));
        assert!(
            store
                .claim_at(&token, Some(other), &[ChallengeSource::Sso], now)
                .is_none()
        );
        assert_eq!(
            store.peek_at(&token, Some(owner), &[ChallengeSource::Sso], now),
            Some(owner)
        );
        assert!(
            store
                .claim_at(&token, Some(owner), &[ChallengeSource::Sso], now)
                .is_some()
        );
    }

    #[test]
    fn peek_不消费且成功消费后重放失败() {
        let mut store = ChallengeStore::default();
        let user_id = Uuid::new_v4();
        let now = Instant::now();
        let token = store
            .issue_at(user_id, ChallengeSource::EmailCode, now, 10)
            .unwrap_or_else(|| panic!("应签发成功"));

        assert_eq!(
            store.peek_at(&token, Some(user_id), &[ChallengeSource::EmailCode], now),
            Some(user_id)
        );
        assert_eq!(
            store.peek_at(&token, Some(user_id), &[ChallengeSource::EmailCode], now),
            Some(user_id)
        );
        assert!(
            store
                .claim_at(&token, Some(user_id), &[ChallengeSource::EmailCode], now,)
                .is_some()
        );
        assert!(
            store
                .peek_at(&token, Some(user_id), &[ChallengeSource::EmailCode], now,)
                .is_none()
        );
    }

    #[test]
    fn 同一_challenge_只能成功消费一次() {
        let mut store = ChallengeStore::default();
        let user_id = Uuid::new_v4();
        let now = Instant::now();
        let token = store
            .issue_at(user_id, ChallengeSource::Password, now, 10)
            .unwrap_or_else(|| panic!("应签发成功"));
        assert!(
            store
                .claim_at(&token, Some(user_id), &[ChallengeSource::Password], now)
                .is_some()
        );
        assert!(
            store
                .claim_at(&token, Some(user_id), &[ChallengeSource::Password], now)
                .is_none()
        );
    }

    #[test]
    fn 来源不符不能消费() {
        let mut store = ChallengeStore::default();
        let user_id = Uuid::new_v4();
        let now = Instant::now();
        let token = store
            .issue_at(user_id, ChallengeSource::Sso, now, 10)
            .unwrap_or_else(|| panic!("应签发成功"));
        assert!(
            store
                .claim_at(&token, Some(user_id), &[ChallengeSource::EmailCode], now)
                .is_none()
        );
    }

    #[test]
    fn 容量上限拒绝新凭证且同用户新凭证替换旧凭证() {
        let mut store = ChallengeStore::default();
        let first_user = Uuid::new_v4();
        let second_user = Uuid::new_v4();
        let now = Instant::now();
        let first = store
            .issue_at(first_user, ChallengeSource::Sso, now, 1)
            .unwrap_or_else(|| panic!("首个凭证应成功"));
        assert!(
            store
                .issue_at(second_user, ChallengeSource::Sso, now, 1)
                .is_none()
        );
        let replacement = store
            .issue_at(first_user, ChallengeSource::Sso, now, 1)
            .unwrap_or_else(|| panic!("同用户替换不应被容量限制"));
        assert!(
            store
                .claim_at(&first, Some(first_user), &[ChallengeSource::Sso], now)
                .is_none()
        );
        assert!(
            store
                .claim_at(&replacement, Some(first_user), &[ChallengeSource::Sso], now)
                .is_some()
        );
    }
}
