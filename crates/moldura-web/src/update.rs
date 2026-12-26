use axum::Router;

use crate::server::WebState;

pub fn router() -> Router<WebState> {
    Router::new()
}
