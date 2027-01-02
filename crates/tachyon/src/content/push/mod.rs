//! Push: a folder of files read, matched to server documents, compared, and written.

mod compare;
mod local;
mod matching;
mod preflight;
mod publishing;
mod read;
mod write;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use tachyon_core::publish;
use tachyon_core::schema::{Field, FieldKind, RelationTo, data_fields};
use tachyon_core::uploads::SERVER_SET;
use tachyon_core::{is_slug, normalize_date_time, richtext, slugify};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::files::{self, Entry, Walk};
use super::out::shown;
use super::uploads::{self, Outcome, Uploads};
use super::{Matching, Mode, PushArgs, Remote, Site, as_id, draft_param, front_matter};
use crate::client::{self, Client, Exit, Failure, Fatal, Method};

use compare::*;
pub(crate) use local::target_for;
use local::*;
use matching::*;
pub(crate) use matching::{
    MAX_IN, MAX_URL, Why, encode, failed, find, lookup, page, route, value_at,
};
use preflight::*;
use publishing::*;
use read::*;
pub(crate) use read::{Spot, Status, read_document};
pub(crate) use write::TAKEN;
pub use write::run;
use write::*;
