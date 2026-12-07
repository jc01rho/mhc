//! The local-only mark refuses `requestApi` before any I/O. The mark is process-wide and stays
//! set for the life of the process, so it has a test binary of its own: every case here runs
//! after `mark_local_only_process()` and none of them may reach the network.

use account_core::protocol_request::{ApiRequest, request_api};
use maho_service_endpoints::{LocalOnlyNetworkRefused, is_local_only_process};

#[tokio::test]
async fn a_marked_process_refuses_the_request_before_it_dials() {
    maho_service_endpoints::mark_local_only_process();
    assert!(is_local_only_process());
    // Port 1 on loopback has no listener, so anything that tried to dial would answer with a
    // transport failure instead of this typed refusal.
    let error = request_api("http://127.0.0.1:1", "/v1/health", &ApiRequest::get())
        .await
        .expect_err("refused before I/O");
    let refused = error
        .downcast_ref::<LocalOnlyNetworkRefused>()
        .expect("a LocalOnlyNetworkRefused");
    assert_eq!(refused.code(), "local_only_network_refused");
    assert_eq!(
        refused.site(),
        "service-auth/protocol-request.ts requestApi"
    );
}
