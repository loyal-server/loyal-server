//! The dashboard in development opens without signing in. This is here only, so
//! that no finished app can contain it.

use app_data::admins::{Admin, Role};
use axum::body::Body;
use axum::http::{Response, StatusCode};
use runtime::{AdminAsked, Boxed, Dashboard, Gate};
use serde_json::{Value, json};

/// Lets everyone in as an owner. Only this computer can connect.
pub struct Developer;

impl Gate for Developer {
    fn admin(&self, _: &AdminAsked) -> Result<Option<Admin>, Response<Body>> {
        Ok(Some(Admin {
            id: "dev-admin".into(),
            name: "developer".into(),
            role: Role::Owner,
        }))
    }

    fn state(&self) -> Value {
        json!({ "signIn": false })
    }

    fn sign_in<'a>(&'a self, _: &'a Dashboard, _: AdminAsked) -> Boxed<'a> {
        Box::pin(async {
            let mut response = Response::new(Body::from(
                "{\"error\":{\"code\":\"not_found\",\"message\":\"There is nothing to sign in to in development\"}}",
            ));
            *response.status_mut() = StatusCode::NOT_FOUND;
            response
        })
    }
}
