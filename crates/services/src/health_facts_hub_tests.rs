// SPDX-License-Identifier: Apache-2.0
use super::*;
use ports::Clock;
use protocol::health_facts::FEATURE;

#[tokio::test]
async fn the_latest_report_requires_current_manage_permission() {
    let f = Fixture::new().await;
    assert!(
        f.hub
            .host_capabilities()
            .await
            .features
            .contains(&FEATURE.into())
    );
    let ordinary = artifact_access::device_with(
        &f,
        12,
        Grants {
            view: true,
            tasks: true,
            ..Grants::default()
        },
    )
    .await;
    let manager = artifact_access::device_with(
        &f,
        13,
        Grants {
            admin: true,
            ..Grants::default()
        },
    )
    .await;
    assert_eq!(
        f.hub.query(&manager, Query::HealthFacts).await.unwrap(),
        QueryData::HealthFacts {
            report: None,
            refreshing: true
        },
    );
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let data = f.hub.query(&manager, Query::HealthFacts).await.unwrap();
            if matches!(
                data,
                QueryData::HealthFacts {
                    refreshing: false,
                    ..
                }
            ) {
                break data;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the initial scan finishes");
    let QueryData::HealthFacts {
        report: Some(report),
        refreshing: false,
    } = &first
    else {
        panic!("complete health report expected");
    };
    assert_eq!(report.checked_at, f.clock.now());
    assert_eq!(
        report.filesystem_cleanup_supported,
        cfg!(target_os = "linux")
    );
    assert_eq!(
        f.hub
            .query(&Caller::local_owner(), Query::HealthFacts)
            .await
            .unwrap(),
        first
    );
    assert_eq!(
        f.hub
            .query(&ordinary, Query::HealthFacts)
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied,
    );
    let Principal::Device { device_id } = manager.principal else {
        panic!("device expected");
    };
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::SetDeviceGrants {
                device_id,
                expected: Some(manager.grants.clone()),
                grants: Grants::default(),
            }),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    assert_eq!(
        f.hub
            .query(&manager, Query::HealthFacts)
            .await
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied,
    );
}
