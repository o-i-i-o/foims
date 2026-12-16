//! Cron 表达式校验与下次执行时间计算。

use chrono::Utc;
use foims_common::msg;
use tokio_cron_scheduler::Job;

use crate::error::{SchedulerError, SchedulerResult};

/// 计算 cron 表达式的下一次执行时间。
///
/// 通过 `tokio-cron-scheduler` 创建仅用于计算的临时 Job，从而复用其
/// croner 解析器、5 字段补秒、dom/dow AND 语义和搜索上限，避免维护第二套
/// 日期匹配规则。临时 Job 不会加入调度器，也不会执行闭包。
///
/// 先执行严格字段校验以保留原有 i18n 错误键，再由 croner 计算；
/// 语法合法但不存在未来触发时间（如 2 月 30 日）统一返回计算失败。
pub fn calculate_next_run(cron_expression: &str) -> SchedulerResult<chrono::DateTime<Utc>> {
    let parts: Vec<&str> = cron_expression.split_whitespace().collect();
    if parts.len() != 5 && parts.len() != 6 {
        return Err(SchedulerError::Validation(
            msg("server.task.cron_expression_invalid").with("expression", cron_expression),
        ));
    }
    let is_five_fields = parts.len() == 5;
    let cron_parts: Vec<&str> = if is_five_fields {
        // 5 字段表达式按惯例在前面补秒位；croner 也会执行相同补全。
        vec!["0", parts[0], parts[1], parts[2], parts[3], parts[4]]
    } else {
        parts
    };

    // 先执行严格的结构与范围校验，避免 croner 容忍空枚举段等旧实现拒绝的输入。
    validate_cron_parts(&cron_parts)?;

    // tokio-cron-scheduler 要求 6 段（秒 分 时 日 月 周），5 段输入先补 0 秒。
    let normalized = if is_five_fields {
        cron_parts.join(" ")
    } else {
        cron_expression.to_string()
    };

    // Job::new_async 只解析并计算 next_tick，不会注册或运行任务。
    let job = Job::new_async(normalized, |_, _| Box::pin(async {}));
    let mut job = job.map_err(|_| {
        SchedulerError::Validation(
            msg("server.task.cron_expression_invalid").with("expression", cron_expression),
        )
    })?;

    let data = job
        .job_data()
        .map_err(|_| SchedulerError::Validation(msg("server.task.cron_next_run_calc_failed")))?;
    data.next_tick_utc()
        .ok_or_else(|| SchedulerError::Validation(msg("server.task.cron_next_run_calc_failed")))
}

/// 按字段执行与旧实现一致的语法和取值范围校验，并返回具体 i18n 错误。
///
/// 校验器不判断某个日期是否真实存在，也不参与下次执行时间计算；
/// 日期是否可触发由 croner 的搜索结果决定。
fn validate_cron_parts(parts: &[&str]) -> SchedulerResult<()> {
    validate_cron_field(parts[0], (0, 59))?;
    validate_cron_field(parts[1], (0, 59))?;
    validate_cron_field(parts[2], (0, 23))?;
    validate_day_of_month(parts[3])?;
    validate_cron_field(parts[4], (1, 12))?;
    validate_cron_field(parts[5], (0, 7))?;
    Ok(())
}

/// 日字段校验：允许独立的 `L`（当月最后一天）与普通列表混用。
fn validate_day_of_month(field: &str) -> Result<(), SchedulerError> {
    if !field.contains('L') {
        return validate_cron_field(field, (1, 31));
    }
    for part in field.split(',') {
        if part == "L" {
            continue;
        }
        // 非独立 L 的扩展形式仍按普通字段拒绝，保持旧输入契约。
        validate_cron_field(part, (1, 31))?;
    }
    Ok(())
}

/// 校验单个字段的 `*`、枚举、范围、步进和数字语法。
///
/// 这里不传入待匹配时间值，只检查字段自身结构、端点和步长；星期 0..7
/// 均按 croner 的合法范围接受，7 的周日归一化由 croner 负责。
fn validate_cron_field(field: &str, bounds: (i32, i32)) -> Result<(), SchedulerError> {
    let (lo, hi) = bounds;
    let in_bounds = |value: i32| value >= lo && value <= hi;

    if field == "*" {
        return Ok(());
    }

    if field.contains(',') {
        for part in field.split(',') {
            // 空段会落入数字解析失败，避免 croner 宽松跳过空枚举项。
            validate_cron_field(part, bounds)?;
        }
        return Ok(());
    }

    if field.contains('/') {
        let parts: Vec<&str> = field.split('/').collect();
        if parts.len() != 2 {
            return Err(SchedulerError::Validation(
                msg("server.task.cron_field_invalid").with("field", field),
            ));
        }
        let step: i32 = parts[1].parse().map_err(|_| {
            SchedulerError::Validation(msg("server.task.cron_step_invalid").with("value", parts[1]))
        })?;
        if step < 1 {
            return Err(SchedulerError::Validation(
                msg("server.task.cron_step_invalid").with("value", parts[1]),
            ));
        }
        let base_field = parts[0];
        if base_field == "*" {
            return Ok(());
        }
        if base_field.contains('-') {
            let range: Vec<&str> = base_field.split('-').collect();
            if range.len() != 2 {
                return Err(SchedulerError::Validation(
                    msg("server.task.cron_field_invalid").with("field", field),
                ));
            }
            let start = parse_range_bound(range[0], RangeBound::Start)?;
            let end = parse_range_bound(range[1], RangeBound::End)?;
            if !in_bounds(start) || !in_bounds(end) || start > end {
                return Err(SchedulerError::Validation(
                    msg("server.task.cron_field_invalid").with("field", field),
                ));
            }
            return Ok(());
        }
        let base: i32 = base_field.parse().map_err(|_| {
            SchedulerError::Validation(
                msg("server.task.cron_base_invalid").with("value", base_field),
            )
        })?;
        if !in_bounds(base) {
            return Err(SchedulerError::Validation(
                msg("server.task.cron_base_invalid").with("value", base_field),
            ));
        }
        return Ok(());
    }

    if field.contains('-') {
        let parts: Vec<&str> = field.split('-').collect();
        if parts.len() != 2 {
            return Err(SchedulerError::Validation(
                msg("server.task.cron_field_invalid").with("field", field),
            ));
        }
        let start = parse_range_bound(parts[0], RangeBound::Start)?;
        let end = parse_range_bound(parts[1], RangeBound::End)?;
        if !in_bounds(start) || !in_bounds(end) || start > end {
            return Err(SchedulerError::Validation(
                msg("server.task.cron_field_invalid").with("field", field),
            ));
        }
        return Ok(());
    }

    let value: i32 = field.parse().map_err(|_| {
        SchedulerError::Validation(msg("server.task.cron_field_value_invalid").with("field", field))
    })?;
    if !in_bounds(value) {
        return Err(SchedulerError::Validation(
            msg("server.task.cron_field_value_invalid").with("field", field),
        ));
    }
    Ok(())
}

/// 范围端点位置决定解析失败时使用的既有 i18n 键。
#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeBound {
    Start,
    End,
}

fn parse_range_bound(text: &str, bound: RangeBound) -> Result<i32, SchedulerError> {
    text.parse().map_err(|_| {
        let key = match bound {
            RangeBound::Start => "server.task.cron_range_start_invalid",
            RangeBound::End => "server.task.cron_range_end_invalid",
        };
        SchedulerError::Validation(msg(key).with("value", text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};

    /// 断言表达式非法并返回 Validation 错误的消息 key。
    fn invalid_key(expr: &str) -> String {
        let Err(SchedulerError::Validation(m)) = calculate_next_run(expr) else {
            panic!("表达式 {expr} 应解析失败");
        };
        m.key().to_string()
    }

    #[test]
    fn 字段数不是5或6_直接拒绝() {
        assert_eq!(invalid_key(""), "server.task.cron_expression_invalid");
        assert_eq!(
            invalid_key("* * * *"),
            "server.task.cron_expression_invalid"
        );
        // 不接受带年份的 7 字段表达式，保持既有输入契约。
        assert_eq!(
            invalid_key("* * * * * * *"),
            "server.task.cron_expression_invalid"
        );
    }

    #[test]
    fn 非数字字面量_返回字段值非法() {
        assert_eq!(
            invalid_key("abc * * * * *"),
            "server.task.cron_field_value_invalid"
        );
    }

    #[test]
    fn 步长非法_返回步长错误() {
        assert_eq!(
            invalid_key("*/x * * * * *"),
            "server.task.cron_step_invalid"
        );
        assert_eq!(
            invalid_key("*/0 * * * * *"),
            "server.task.cron_step_invalid"
        );
    }

    #[test]
    fn 步长基数非法_返回基数错误() {
        assert_eq!(
            invalid_key("a/5 * * * * *"),
            "server.task.cron_base_invalid"
        );
    }

    #[test]
    fn 范围与步进段数超限_返回字段非法() {
        assert_eq!(
            invalid_key("1-2-3 * * * * *"),
            "server.task.cron_field_invalid"
        );
        assert_eq!(
            invalid_key("1/2/3 * * * * *"),
            "server.task.cron_field_invalid"
        );
    }

    #[test]
    fn 范围端点非法_返回对应错误() {
        assert_eq!(
            invalid_key("a-5 * * * * *"),
            "server.task.cron_range_start_invalid"
        );
        assert_eq!(
            invalid_key("1-b * * * * *"),
            "server.task.cron_range_end_invalid"
        );
    }

    #[test]
    fn 每分钟表达式_一分钟内命中() {
        let before = Utc::now();
        let next = calculate_next_run("* * * * * *").unwrap_or_else(|e| panic!("应解析成功: {e}"));
        let after = Utc::now();
        assert!(next > before, "下次执行必须晚于调用前时刻");
        assert!(
            next <= after + chrono::Duration::seconds(61),
            "下次执行应在 1 分钟内"
        );
    }

    #[test]
    fn 指定时刻表达式_命中该时刻() {
        let next = calculate_next_run("* 0 12 * * *").unwrap_or_else(|e| panic!("应解析成功: {e}"));
        assert_eq!((next.minute(), next.hour()), (0, 12));
        assert!(next > Utc::now());
    }

    #[test]
    fn 通配步进与枚举字段_均可计算() {
        let next =
            calculate_next_run("* */15 * * * *").unwrap_or_else(|e| panic!("应解析成功: {e}"));
        assert_eq!(next.minute() % 15, 0);

        let next =
            calculate_next_run("* 0,30 * * * *").unwrap_or_else(|e| panic!("应解析成功: {e}"));
        assert_eq!(next.minute() % 30, 0);
    }

    #[test]
    fn 从不匹配的日期_返回计算失败而非误算() {
        assert_eq!(
            invalid_key("* 0 0 30 2 *"),
            "server.task.cron_next_run_calc_failed"
        );
        assert_eq!(
            invalid_key("0 0 0 31 2 *"),
            "server.task.cron_next_run_calc_failed"
        );
    }

    #[test]
    fn 五字段表达式_秒位为0且可命中() {
        let next = calculate_next_run("0 12 * * *")
            .unwrap_or_else(|e| panic!("5 字段表达式应解析成功: {e}"));
        assert_eq!(next.second(), 0);
        assert_eq!((next.minute(), next.hour()), (0, 12));
        assert!(next > Utc::now());

        let next = calculate_next_run("*/15 * * * *").unwrap_or_else(|e| panic!("应解析成功: {e}"));
        assert_eq!(next.second(), 0);
        assert_eq!(next.minute() % 15, 0);
    }

    #[test]
    fn 六字段表达式_非零秒位可命中() {
        let next = calculate_next_run("30 */5 * * * *")
            .unwrap_or_else(|e| panic!("带非零秒位的表达式应解析成功: {e}"));
        assert_eq!(next.second(), 30);
        assert_eq!(next.minute() % 5, 0);
    }

    #[test]
    fn 二月二十九日_允许超过366天搜索并命中闰年() {
        let next = calculate_next_run("0 0 0 29 2 *")
            .unwrap_or_else(|e| panic!("2 月 29 日应能计算: {e}"));
        assert_eq!((next.month(), next.day()), (2, 29));
        assert!(next > Utc::now());
    }

    #[test]
    fn 星期7及含7范围_由croner正确处理() {
        let next = calculate_next_run("0 0 0 * * 7")
            .unwrap_or_else(|e| panic!("周日表达式应解析成功: {e}"));
        assert_eq!(next.weekday().num_days_from_sunday(), 0);

        // 固定基准时间验证范围展开包含周日 7，避免只断言未来某一天。
        let mut job = Job::new_async("0 0 0 * * 5-7", |_, _| Box::pin(async {}))
            .unwrap_or_else(|e| panic!("5-7 应能解析: {e}"));
        let data = job
            .job_data()
            .unwrap_or_else(|e| panic!("读取临时 Job 数据失败: {e}"));
        let schedule = data
            .schedule()
            .unwrap_or_else(|| panic!("应取得 cron 计划"));
        let sunday = chrono::NaiveDate::from_ymd_opt(2023, 11, 19)
            .unwrap_or_default()
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default()
            .and_utc();
        assert_eq!(sunday.weekday().num_days_from_sunday(), 0);
        assert!(
            schedule
                .is_time_matching(&sunday)
                .unwrap_or_else(|e| panic!("星期匹配失败: {e}"))
        );
    }

    #[test]
    fn 日字段l_命中当月最后一天() {
        let next =
            calculate_next_run("0 0 L * *").unwrap_or_else(|e| panic!("L 表达式应解析成功: {e}"));
        let first_of_next_month = if next.month() == 12 {
            chrono::NaiveDate::from_ymd_opt(next.year() + 1, 1, 1)
        } else {
            chrono::NaiveDate::from_ymd_opt(next.year(), next.month() + 1, 1)
        }
        .unwrap_or_default();
        let expected_day = first_of_next_month.pred_opt().unwrap_or_default().day();
        assert_eq!(next.day(), expected_day);
    }

    #[test]
    fn 前端示例表格表达式_均可计算() {
        for expr in [
            "* * * * *",
            "*/10 * * * *",
            "0 */1 * * *",
            "30 21 * * *",
            "3,15 * * * *",
            "3,15 8-11 * * *",
            "0 0 L * *",
            "0 0 * * 0",
        ] {
            calculate_next_run(expr)
                .unwrap_or_else(|e| panic!("示例表达式 {expr} 应解析成功: {e}"));
        }
    }
}
