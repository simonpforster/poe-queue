use std::sync::Arc;

use poe_queue_application::usecase::auth::AuthUseCase;

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthUseCase>,
}
