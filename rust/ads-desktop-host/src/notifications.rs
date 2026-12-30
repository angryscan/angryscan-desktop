//! Privacy-safe OS notifications strictly derived from aggregated [`ads_app::ScanTraySummary`] counters.

use ads_app::{ScanLifecycleState, ScanTraySummary};

use crate::dto::LocaleDto;

/// Localized, privacy-safe notification title and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    /// Short notification summary/title.
    pub title: String,
    /// Aggregated counter summary without filesystem paths, filenames, URIs, or raw PII.
    pub body: String,
}

/// Formats a localized OS notification strictly from aggregated [`ScanTraySummary`] counters.
///
/// Returns `Some(NotificationPayload)` only for terminal lifecycle states
/// (`Completed`, `Failed`, `Paused`, `Cancelled`), and `None` for non-terminal states
/// (`Running`, `Resumed`, `Interrupted`).
#[must_use]
pub fn format_notification(
    summary: &ScanTraySummary,
    locale: LocaleDto,
) -> Option<NotificationPayload> {
    let scanned = summary.scanned_objects;
    let affected = summary.affected_objects;
    let findings = summary.total_findings;
    let errors = summary.errored_objects;

    match (&summary.state, locale) {
        (ScanLifecycleState::Completed, LocaleDto::Ru) => Some(NotificationPayload {
            title: "Сканирование завершено".to_owned(),
            body: format!(
                "Проверено объектов: {scanned}, с находками: {affected}, находок: {findings}, ошибок: {errors}."
            ),
        }),
        (ScanLifecycleState::Completed, LocaleDto::En) => Some(NotificationPayload {
            title: "Scan completed".to_owned(),
            body: format!(
                "Scanned objects: {scanned}, affected: {affected}, findings: {findings}, errors: {errors}."
            ),
        }),
        (ScanLifecycleState::Failed, LocaleDto::Ru) => Some(NotificationPayload {
            title: "Ошибка сканирования".to_owned(),
            body: format!("Проверено объектов: {scanned}, находок: {findings}, ошибок: {errors}."),
        }),
        (ScanLifecycleState::Failed, LocaleDto::En) => Some(NotificationPayload {
            title: "Scan failed".to_owned(),
            body: format!("Scanned objects: {scanned}, findings: {findings}, errors: {errors}."),
        }),
        (ScanLifecycleState::Paused { .. }, LocaleDto::Ru) => Some(NotificationPayload {
            title: "Сканирование приостановлено".to_owned(),
            body: format!(
                "Проверено объектов: {scanned}, с находками: {affected}, находок: {findings}."
            ),
        }),
        (ScanLifecycleState::Paused { .. }, LocaleDto::En) => Some(NotificationPayload {
            title: "Scan paused".to_owned(),
            body: format!(
                "Scanned objects: {scanned}, affected: {affected}, findings: {findings}."
            ),
        }),
        (ScanLifecycleState::Cancelled, LocaleDto::Ru) => Some(NotificationPayload {
            title: "Сканирование отменено".to_owned(),
            body: format!("Проверено объектов: {scanned}, находок: {findings}."),
        }),
        (ScanLifecycleState::Cancelled, LocaleDto::En) => Some(NotificationPayload {
            title: "Scan cancelled".to_owned(),
            body: format!("Scanned objects: {scanned}, findings: {findings}."),
        }),
        (
            ScanLifecycleState::Running
            | ScanLifecycleState::Resumed { .. }
            | ScanLifecycleState::Interrupted { .. },
            _,
        ) => None,
    }
}

/// Sends a best-effort desktop OS notification via `notify-rust`.
///
/// Never panics or fails the host when no notification daemon is running.
pub fn send_os_notification(payload: &NotificationPayload) {
    let _ = notify_rust::Notification::new()
        .appname("Angry Data Scanner")
        .summary(&payload.title)
        .body(&payload.body)
        .show();
}

#[cfg(test)]
mod tests {
    use ads_app::{ScanLifecycleState, ScanProgressSnapshot, ScanTraySummary};

    use super::format_notification;
    use crate::dto::LocaleDto;

    fn sample_summary(state: ScanLifecycleState) -> ScanTraySummary {
        let mut snapshot = ScanProgressSnapshot::default();
        snapshot.stats.completed_scanned.count = 42;
        snapshot.active_objects = serde_json::from_value(serde_json::json!([
            {
                "object_id": 1u64,
                "uri": "/home/alice/confidential/passport_ivanov_4512_987654.xlsx",
                "scanned_bytes": 100u64,
                "total_bytes": 100u64,
                "preliminary_hits": 3u64
            }
        ]))
        .expect("active objects");

        let mut summary = ScanTraySummary::from_snapshot(
            Some("01TEST00000000000000000000".to_owned()),
            state,
            &snapshot,
            5,
            12,
            0,
        );
        summary.errored_objects = 3;
        summary
    }

    #[test]
    fn terminal_states_format_localized_notifications_without_pii_or_paths() {
        let terminal_states = [
            ScanLifecycleState::Completed,
            ScanLifecycleState::Failed,
            ScanLifecycleState::Paused { epoch: 1 },
            ScanLifecycleState::Cancelled,
        ];

        for state in terminal_states {
            for locale in [LocaleDto::Ru, LocaleDto::En] {
                let summary = sample_summary(state);
                let payload = format_notification(&summary, locale).expect("terminal notification");

                assert_ne!(payload.title, "");
                assert!(payload.body.contains("42"));
                assert!(payload.body.contains("12"));
                match (state, locale) {
                    (ScanLifecycleState::Completed, LocaleDto::Ru) => {
                        assert!(payload.body.contains("с находками: 5"));
                        assert!(payload.body.contains("ошибок: 3"));
                    }
                    (ScanLifecycleState::Completed, LocaleDto::En) => {
                        assert!(payload.body.contains("affected: 5"));
                        assert!(payload.body.contains("errors: 3"));
                    }
                    (ScanLifecycleState::Failed, LocaleDto::Ru) => {
                        assert!(payload.body.contains("ошибок: 3"));
                    }
                    (ScanLifecycleState::Failed, LocaleDto::En) => {
                        assert!(payload.body.contains("errors: 3"));
                    }
                    (ScanLifecycleState::Paused { .. }, LocaleDto::Ru) => {
                        assert!(payload.body.contains("с находками: 5"));
                    }
                    (ScanLifecycleState::Paused { .. }, LocaleDto::En) => {
                        assert!(payload.body.contains("affected: 5"));
                    }
                    (ScanLifecycleState::Cancelled, _) => {}
                    _ => unreachable!("only terminal states in test"),
                }
                assert!(!payload.title.contains("/home/alice"));
                assert!(!payload.body.contains("/home/alice"));
                assert!(!payload.body.contains("passport_ivanov"));
                assert!(!payload.body.contains("4512_987654"));
                assert!(!payload.body.contains("01TEST00000000000000000000"));
            }
        }
    }

    #[test]
    fn non_terminal_states_do_not_emit_notifications() {
        let non_terminal = [
            ScanLifecycleState::Running,
            ScanLifecycleState::Resumed { epoch: 2 },
            ScanLifecycleState::Interrupted { epoch: 3 },
        ];

        for state in non_terminal {
            let summary = sample_summary(state);
            assert!(format_notification(&summary, LocaleDto::Ru).is_none());
            assert!(format_notification(&summary, LocaleDto::En).is_none());
        }
    }
}
