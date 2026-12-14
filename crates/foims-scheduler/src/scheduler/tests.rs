use super::*;

#[test]
fn error_message_提取各变体内部消息() {
    let cases: Vec<SchedulerError> = vec![
        SchedulerError::Database(msg("server.a")),
        SchedulerError::NotFound(msg("server.b")),
        SchedulerError::Validation(msg("server.c")),
        SchedulerError::Conflict(msg("server.d")),
        SchedulerError::TaskNotFound(msg("server.e")),
        SchedulerError::Execution(msg("server.f")),
        SchedulerError::Internal(msg("server.g")),
    ];
    let expected = [
        "server.a", "server.b", "server.c", "server.d", "server.e", "server.f", "server.g",
    ];
    for (err, key) in cases.into_iter().zip(expected) {
        assert_eq!(error_message(&err).key(), key);
    }
}

#[test]
fn error_message_保留动态参数() {
    let err = SchedulerError::Validation(
        msg("server.task.cron_expression_invalid").with("expression", "bad"),
    );
    let message = error_message(&err);
    assert_eq!(message.key(), "server.task.cron_expression_invalid");
    assert_eq!(message.params().len(), 1);
}
