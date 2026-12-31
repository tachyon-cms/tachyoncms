//! The audit log: what a host command or a job changed. Write only; nothing here reads or
//! deletes a row, so no code path can quietly rewrite the record.

use std::net::IpAddr;

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError};

/// Who did it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    Host,
    User(Uuid),
    Key(Uuid),
    System,
}

impl Actor {
    fn parts(self) -> (&'static str, Option<Uuid>) {
        match self {
            Self::Host => ("host", None),
            Self::User(id) => ("user", Some(id)),
            Self::Key(id) => ("key", Some(id)),
            Self::System => ("system", None),
        }
    }
}

/// One thing that happened.
pub struct Entry<'a> {
    pub actor: Actor,
    pub action: &'a str,
    pub subject: Option<(&'a str, Uuid)>,
    pub client: Option<IpAddr>,
    pub detail: Value,
}

/// Records `e` on `conn`, so it commits or rolls back with the change it describes.
pub async fn write(conn: &mut PgConnection, e: &Entry<'_>) -> Result<Uuid, DbError> {
    let id = Uuid::now_v7();
    let (actor_type, actor_id) = e.actor.parts();
    let (subject_type, subject_id) = e.subject.unzip();
    sqlx::query!(
        "INSERT INTO audit_log (id, tenant_id, actor_type, actor_id, action, subject_type, subject_id, client, detail)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text::inet, $9)",
        id,
        DEFAULT_TENANT,
        actor_type,
        actor_id,
        e.action,
        subject_type,
        subject_id,
        e.client.map(|c| c.to_string()),
        e.detail,
    )
    .execute(conn)
    .await?;
    Ok(id)
}
