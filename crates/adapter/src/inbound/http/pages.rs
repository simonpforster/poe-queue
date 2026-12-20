use askama::Template;
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use poe_queue_application::port::inbound::auth::AuthenticatedUser;

fn render_template(template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("template render error: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR, "render error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "pages/login.html")]
pub struct LoginPage {
    pub error: Option<String>,
}

impl IntoResponse for LoginPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

#[derive(Template)]
#[template(path = "pages/register.html")]
pub struct RegisterPage {
    pub error: Option<String>,
}

impl IntoResponse for RegisterPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

#[derive(Template)]
#[template(path = "pages/dashboard.html")]
pub struct DashboardPage {
    pub user: AuthenticatedUser,
    pub groups: Vec<GroupSummary>,
}

impl IntoResponse for DashboardPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

pub struct GroupSummary {
    pub id: String,
    pub name: String,
    pub member_count: usize,
}

pub async fn login_page() -> LoginPage {
    LoginPage { error: None }
}

pub async fn register_page() -> RegisterPage {
    RegisterPage { error: None }
}

pub async fn dashboard_page(Extension(user): Extension<AuthenticatedUser>) -> DashboardPage {
    DashboardPage {
        user,
        groups: vec![],
    }
}
