//! Serving a test router on a loopback port.

use std::net::SocketAddr;

/// Serve `app` on an ephemeral loopback port, as every serve leg is, and return the address.
pub(crate) async fn serve_on_loopback(app: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a loopback port");
    let addr = listener.local_addr().expect("read the bound address");
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve the test router");
    });
    addr
}
