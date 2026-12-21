use std::sync::Arc;

use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthUseCase>,
    pub groups: Arc<GroupUseCase>,
    pub items: Arc<ItemUseCase>,
}
