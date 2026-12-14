use super::*;

/// 派发到期任务：进程内去重 + 跨实例会话锁 + 数据库条件认领。
pub(super) async fn dispatch_due_tasks(
    pool: &sqlx::PgPool,
    registry: &TaskRegistryRef,
    db_config: &DatabaseConfig,
    running_map: Arc<Mutex<HashSet<uuid::Uuid>>>,
    workers: &Arc<AsyncMutex<JoinSet<()>>>,
    shutdown: &watch::Receiver<bool>,
) {
    let due: Vec<ScheduledTask> = match sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at
         FROM scheduled_tasks
         WHERE enabled = true AND next_run_at IS NOT NULL AND next_run_at <= NOW()
         ORDER BY next_run_at ASC",
    )
    .fetch_all(pool)
    .await
    {
        Ok(tasks) => tasks,
        Err(e) => {
            log_error!("log.task.query_failed", error = e);
            return;
        }
    };

    for task in due {
        // 查询到期任务期间收到关闭通知时不再派发新执行；已启动的任务由
        // shutdown 在 JoinSet 中等待，任务行的 next_run_at 保持原值。
        if *shutdown.borrow() {
            break;
        }
        let newly_claimed = {
            let mut running = running_map
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            running.insert(task.id)
        };
        if !newly_claimed {
            continue;
        }
        let guard = DispatchRunningGuard {
            running_map: running_map.clone(),
            task_id: task.id,
        };
        let pool = pool.clone();
        let registry = registry.clone();
        let db_config = db_config.clone();
        // 执行 future 与派发循环共用受管 JoinSet：shutdown 在循环退出后
        // 继续 join_next，避免备份/日志写回等任务脱离调度器生命周期。
        let mut workers = workers.lock().await;
        workers.spawn(async move {
            // guard 随任务执行未来存活，结束或取消时自动移除进程内占用标记。
            let _guard = guard;
            if let Err(e) = dispatch_single_task(pool, registry, db_config, task).await {
                log_error!("log.task.dispatch_failed", error = e);
            }
        });
    }
}

async fn dispatch_single_task(
    pool: sqlx::PgPool,
    registry: TaskRegistryRef,
    db_config: DatabaseConfig,
    task: ScheduledTask,
) -> Result<(), sqlx::Error> {
    let Some(mut execution_lock) = try_acquire_task_execution_lock(&pool, task.id).await? else {
        log_warn!("log.task.overlap_skipped", name = task.name);
        return Ok(());
    };

    let dispatch_result =
        dispatch_with_lock(pool, registry, db_config, &mut execution_lock, task).await;
    let release_result = execution_lock.release().await;
    match dispatch_result {
        Err(error) => {
            if let Err(unlock_error) = release_result {
                log_warn!("log.task.lock_release_failed", error = unlock_error);
            }
            Err(error)
        }
        Ok(()) => release_result,
    }
}

async fn dispatch_with_lock(
    pool: sqlx::PgPool,
    registry: TaskRegistryRef,
    db_config: DatabaseConfig,
    execution_lock: &mut TaskExecutionLock,
    task: ScheduledTask,
) -> Result<(), sqlx::Error> {
    let claimed_at = Utc::now();
    let next_run = match tokio::task::spawn_blocking({
        let cron_expr = task.cron_expression.clone();
        move || calculate_next_run(&cron_expr)
    })
    .await
    {
        Ok(Ok(next)) => Some(next),
        Ok(Err(e)) => {
            log_error!(
                "log.task.next_run_update_failed",
                name = task.name,
                error = error_message(&e).log_string()
            );
            None
        }
        Err(e) => {
            log_error!("log.task.next_run_calc_task_failed", error = e);
            None
        }
    };
    // 非法 cron 按 1 小时退避，避免每分钟重复触发；正常 cron 从认领时刻计算。
    let effective_next_run = next_run.unwrap_or(claimed_at + chrono::Duration::hours(1));

    let mut claim_tx = execution_lock.begin().await?;
    // cron 与认领时读到的一致才推进 next_run_at；管理员在执行期间修改 cron
    // 会同时更新表达式和 next_run_at，不能被这次旧快照覆盖。
    let claimed = sqlx::query(
        "UPDATE scheduled_tasks SET next_run_at = $2
         WHERE id = $1 AND enabled = true AND cron_expression = $3
           AND next_run_at IS NOT NULL AND next_run_at <= NOW()",
    )
    .bind(task.id)
    .bind(effective_next_run)
    .bind(&task.cron_expression)
    .execute(&mut *claim_tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        claim_tx.rollback().await?;
        return Ok(());
    }
    claim_tx.commit().await?;

    let started_at = Utc::now();
    let routine_debug = registry.debug_routine_logs(&task.task_type);
    if routine_debug {
        log_debug!(
            "log.task.running",
            name = task.name,
            task_type = task.task_type
        );
    } else {
        log_info!(
            "log.task.running",
            name = task.name,
            task_type = task.task_type
        );
    }

    // 连接池与数据库配置由本次执行独占并直接移交任务上下文；任务行后续
    // 只读取 id、名称、类型与 cron，config 无需再复制一份。
    let ctx = TaskContext {
        pool,
        config: task.config,
        db_config,
    };
    let result = registry.execute(&task.task_type, &ctx).await;
    let end_time = Utc::now();
    let summary = TaskExecutionSummary::new(&task.task_type, &result);
    let duration = execution_duration_ms(started_at, end_time);

    let mut write_tx = execution_lock.begin().await?;
    sqlx::query(
        r"INSERT INTO task_logs (id, task_name, status, details, start_time, end_time, duration)
           VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(&task.name)
    .bind(summary.status)
    .bind(sqlx::types::Json(&summary.details))
    .bind(started_at)
    .bind(end_time)
    .bind(duration)
    .execute(&mut *write_tx)
    .await?;

    sqlx::query("UPDATE scheduled_tasks SET last_run_at = $1, last_result = $2 WHERE id = $3")
        .bind(started_at)
        .bind(summary.status)
        .bind(task.id)
        .execute(&mut *write_tx)
        .await?;
    write_tx.commit().await?;

    if summary.status == "success" {
        if routine_debug {
            log_debug!(
                "log.task.completed",
                name = task.name,
                result = summary.log_text
            );
        } else {
            log_info!(
                "log.task.completed",
                name = task.name,
                result = summary.log_text
            );
        }
    } else {
        log_error!(
            "log.task.failed",
            name = task.name,
            error = summary.log_text
        );
    }
    Ok(())
}
