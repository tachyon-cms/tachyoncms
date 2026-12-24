//! Who made something, by name only: never an email, so a route that names its authors
//! doesn't become a way to read the users list.

use std::collections::HashMap;

use tachyon_db::auth::{USERS, user_names};
use uuid::Uuid;

use crate::access::Access;
use crate::documents::any_collection;
use crate::{ApiError, AppState};

/// A user as an author: their name, unless a field rule on `users.name` keeps it from the
/// caller, and whether their account was deleted.
pub(crate) struct Named {
    #[allow(dead_code)] // read by the lock routes (S24), which answer `{id, name}`
    pub id: Uuid,
    pub name: Option<String>,
    pub gone: bool,
}

/// Each of `ids` that is a user, in one query. Repeated ids are looked up once.
pub(crate) async fn names(
    state: &AppState,
    access: &Access,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Named>, ApiError> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let users = any_collection(state, USERS)?;
    let readable = access.reads(&users, "name");
    Ok(user_names(&state.pool, &ids)
        .await?
        .into_iter()
        .map(|(id, (name, gone))| {
            let name = name.filter(|_| readable);
            (id, Named { id, name, gone })
        })
        .collect())
}
