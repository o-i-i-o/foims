use std::sync::Arc;

use axum::Router;
use axum::routing::{delete, get, post, put};

use crate::app_state::AppState;

use crate::log::notification::{
    get_notifications, mark_all_notifications_read, mark_notification_read,
};
use crate::log::{get_live_logs, get_login_logs, get_operation_logs, get_run_logs};
use crate::system::certificate;
use crate::system::config::{
    backup_config, disable_init_mode, get_dashboard_stats, get_notification_recipients,
    get_page_timeout_config, get_password_policy, get_smtp_config, get_supported_languages,
    get_system_config, get_system_info, get_webhook_config, restore_config, send_system_email,
    test_smtp_connection, test_webhook, update_language_setting, update_notification_recipients,
    update_page_timeout_config, update_password_policy, update_smtp_config, update_system_config,
    update_webhook_config,
};
use crate::system::scheduled_task::{
    create_scheduled_task, delete_scheduled_task, get_scheduled_task, get_scheduled_tasks,
    get_task_logs, get_task_types, run_scheduled_task_now, toggle_scheduled_task,
    update_scheduled_task,
};
use crate::system::services::{get_services_status, service_operation};

use super::data::{
    data_clear_logs, data_download_template, data_export_csv, data_export_database,
    data_get_logs_stats, data_import_csv, data_preview_logs_clear,
};

pub(super) fn register_system_routes(router: Router<Arc<AppState>>) -> Router<Arc<AppState>> {
    router
        .route("/api/logs/operation", get(get_operation_logs))
        .route("/api/logs/login", get(get_login_logs))
        .route("/api/logs/run", get(get_run_logs))
        .route("/api/logs/live", get(get_live_logs))
        .route("/api/notifications", get(get_notifications))
        .route("/api/notifications/{id}/read", put(mark_notification_read))
        .route(
            "/api/notifications/mark-all-read",
            put(mark_all_notifications_read),
        )
        // 系统管理路由
        .route("/api/system/info", get(get_system_info))
        // 服务管理（foims / nginx 共同管理；服务注册由部署方完成，
        // 程序不做注册，未注册服务操作直接报错）
        .route("/api/system/services", get(get_services_status))
        .route(
            "/api/system/services/{service}/{op}",
            post(service_operation),
        )
        .route("/api/system/dashboard-stats", get(get_dashboard_stats))
        .route("/api/system/disable-init", post(disable_init_mode))
        .route(
            "/api/system/smtp/config",
            get(get_smtp_config).put(update_smtp_config),
        )
        .route("/api/system/smtp/test", post(test_smtp_connection))
        .route("/api/system/smtp/send", post(send_system_email))
        .route(
            "/api/system/webhook/config",
            get(get_webhook_config).put(update_webhook_config),
        )
        .route("/api/system/webhook/test", post(test_webhook))
        .route(
            "/api/system/ldap/config",
            get(foims_auth::ldap::get_ldap_config::<AppState>)
                .put(foims_auth::ldap::update_ldap_config::<AppState>),
        )
        .route(
            "/api/system/ldap/test",
            post(foims_auth::ldap::test_ldap_connection::<AppState>),
        )
        .route(
            "/api/system/sso/config",
            get(foims_auth::sso::get_sso_config::<AppState>)
                .put(foims_auth::sso::update_sso_config::<AppState>),
        )
        .route(
            "/api/system/sso/test",
            post(foims_auth::sso::test_sso_connection::<AppState>),
        )
        .route(
            "/api/system/config",
            get(get_system_config).put(update_system_config),
        )
        .route("/api/system/config/backup", get(backup_config))
        .route("/api/system/config/restore", post(restore_config))
        // 证书管理（生成 /etc/ssl/foims-certs，导入 /etc/ssl/foims-import-certs，
        // 站点根 CA /etc/ssl/foims-ca，导入 CA 池 /etc/ssl/foims-import-cas；
        // CA 的公开下载走 /api/certificate/ca/*。证书仅程序自用，无下载端点）
        .route("/api/system/certificate/list", get(certificate::list))
        .route(
            "/api/system/certificate/generate",
            post(certificate::generate),
        )
        .route("/api/system/certificate/import", post(certificate::import))
        .route(
            "/api/system/certificate/ca/generate",
            post(certificate::ca_generate),
        )
        .route(
            "/api/system/certificate/ca/import",
            post(certificate::ca_import),
        )
        .route(
            "/api/system/certificate/{kind}/{file_stem}",
            delete(certificate::delete),
        )
        .route(
            "/api/system/certificate/{kind}/{file_stem}/apply",
            post(certificate::apply),
        )
        .route("/api/system/languages", get(get_supported_languages))
        .route("/api/system/language", put(update_language_setting))
        .route(
            "/api/system/page-timeout",
            get(get_page_timeout_config).put(update_page_timeout_config),
        )
        .route(
            "/api/system/notification/recipients",
            get(get_notification_recipients).put(update_notification_recipients),
        )
        // 等保密码策略（安全管理员管辖）
        .route(
            "/api/system/password-policy",
            get(get_password_policy).put(update_password_policy),
        )
        .route(
            "/api/system/import-export/import/csv",
            post(data_import_csv).layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route("/api/system/import-export/export/csv", get(data_export_csv))
        .route(
            "/api/system/import-export/export/database",
            get(data_export_database),
        )
        .route(
            "/api/system/import-export/template",
            get(data_download_template),
        )
        .route("/api/system/logs/stats", get(data_get_logs_stats))
        .route("/api/system/logs/clear", post(data_clear_logs))
        .route(
            "/api/system/logs/clear/preview",
            post(data_preview_logs_clear),
        )
        // 日志外发（syslog，安全管理员管辖）
        .route(
            "/api/system/logs/forwarding",
            get(crate::log::forwarding::get_forwarding)
                .put(crate::log::forwarding::update_forwarding),
        )
        .route(
            "/api/system/logs/forwarding/test",
            post(crate::log::forwarding::test_forwarding),
        )
        .route("/api/system/task-types", get(get_task_types))
        .route(
            "/api/system/scheduled-tasks",
            get(get_scheduled_tasks).post(create_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}",
            get(get_scheduled_task)
                .put(update_scheduled_task)
                .delete(delete_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}/toggle",
            post(toggle_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}/run",
            post(run_scheduled_task_now),
        )
        .route("/api/system/scheduled-tasks/logs", get(get_task_logs))
        // Fail2ban 安全管理（应用层）
        .route(
            "/api/system/fail2ban/app/status",
            get(foims_auth::app_fail2ban::get_app_fail2ban_status::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/config",
            put(foims_auth::app_fail2ban::update_app_fail2ban_config::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/ban",
            post(foims_auth::app_fail2ban::app_ban_ip::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/unban",
            post(foims_auth::app_fail2ban::app_unban_ip::<AppState>),
        )
}
