use account_core::device_invite_refusal::GrantRefusalCode;
use account_core::enrollment_grant::{
    GrantDeviceRevokeAnswer, GrantDeviceRevokeCode, GrantDeviceTarget, enrollment_grant_prefix,
    revoke_grant_device,
};
use serde_json::{Value, json};

use crate::support::{FakeService, Reply, assert_contract, calls};

const SESSION: &str = "01a229e9-32f8-7629-b517-601149b3ab95";
const TOKEN: &str = "device-access-token";

fn target(device_id: &str) -> GrantDeviceTarget<'_> {
    GrantDeviceTarget {
        grant: "grant-1",
        device_id,
        session: SESSION,
    }
}

fn refused(code: GrantDeviceRevokeCode, details: Option<Value>) -> GrantDeviceRevokeAnswer {
    GrantDeviceRevokeAnswer::Refused { code, details }
}

#[test]
fn the_listed_prefix_for_a_grant_the_account_lists_and_none_for_another() {
    let service = FakeService::start(|_| {
        Reply::json(
            200,
            json!({
                "devices": [],
                "browsers": [],
                "enrollmentGrants": [{ "id": "grant-1", "namePrefix": "agent-", "maxDevices": 2, "enrolled": 0 }],
            }),
        )
    });
    let session = service.session(TOKEN);
    assert_eq!(
        enrollment_grant_prefix(&session, "grant-1").expect("read"),
        Some("agent-".to_string())
    );
    assert_eq!(
        enrollment_grant_prefix(&session, "grant-2").expect("read"),
        None
    );
    assert_contract(&service.seen(), TOKEN);
}

#[test]
fn a_device_enrolled_under_a_grant_is_revoked_on_the_scoped_route_with_the_spends_session() {
    let service = FakeService::start(|_| Reply::empty(204));
    let answer =
        revoke_grant_device(&service.session(TOKEN), &target("dev/new")).expect("answered");
    assert_eq!(answer, GrantDeviceRevokeAnswer::Revoked);
    let seen = service.seen();
    assert_eq!(
        calls(&seen),
        vec![(
            "POST",
            "/v1/account/enrollment-grants/grant-1/devices/dev%2Fnew/revoke"
        )]
    );
    assert_eq!(seen[0].body, Some(json!({ "session": SESSION })));
    assert_contract(&seen, TOKEN);
}

#[test]
fn each_service_refusal_reads_as_its_typed_answer() {
    let grant = |refusal: &str| {
        Reply::refusal(
            "forbidden",
            Some(json!({ "reason": "enrollment_grant", "refusal": refusal })),
            403,
        )
    };
    let cases = [
        (
            "another spender or session",
            grant("not_spender"),
            refused(
                GrantDeviceRevokeCode::Grant(GrantRefusalCode::NotSpender),
                None,
            ),
        ),
        (
            "an unknown grant",
            grant("unknown"),
            refused(
                GrantDeviceRevokeCode::Grant(GrantRefusalCode::GrantUnknown),
                None,
            ),
        ),
        (
            "no such device",
            Reply::refusal("not_found", None, 404),
            refused(GrantDeviceRevokeCode::NotFound, None),
        ),
        (
            "a signed-out caller",
            Reply::refusal("unauthorized", None, 401),
            refused(GrantDeviceRevokeCode::SignedOut, None),
        ),
        (
            "a service failure",
            Reply::refusal("internal", None, 503),
            refused(
                GrantDeviceRevokeCode::AccountsUnreachable,
                Some(json!({ "status": 503 })),
            ),
        ),
    ];
    for (case, reply, expected) in cases {
        let service = FakeService::start(move |_| reply.clone());
        let answer = revoke_grant_device(&service.session(TOKEN), &target("dev-new")).expect(case);
        assert_eq!(answer, expected, "{case}");
        assert_contract(&service.seen(), TOKEN);
    }
}
