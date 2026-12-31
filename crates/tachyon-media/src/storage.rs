//! Where files live: a local directory or a bucket, behind one interface.
//!
//! Every key is made here or by `object_key`, never taken from a request: a key that would
//! leave its storage (`..`, an empty segment, NUL) is refused before any store sees it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use object_store::aws::{AmazonS3Builder, AwsCredential, AwsCredentialProvider};
use object_store::azure::{AzureConfigKey, MicrosoftAzureBuilder};
use object_store::buffered::BufWriter;
use object_store::gcp::GoogleCloudStorageBuilder;
use object_store::local::LocalFileSystem;
use object_store::path::Path as Key;
use object_store::signer::{HeaderValue, Method, SignedUrlOptions, Signer};
use object_store::{
    Attribute, Attributes, GetOptions, GetRange, GetResult, ObjectMeta, ObjectStore, ObjectStoreExt,
};
use tachyon_core::uploads::{content_disposition, sandboxed};
use tokio::io::AsyncWriteExt;
use url::Url;
use uuid::Uuid;

/// What kind of store a `[storage.<name>]` is, with what it needs to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adapter {
    Local {
        root: PathBuf,
    },
    S3 {
        bucket: String,
        endpoint: Option<String>,
        region: Option<String>,
    },
    Azure {
        container: String,
        account: String,
        endpoint: Option<String>,
    },
    Gcs {
        bucket: String,
        /// Another base URL than Google's, for an emulator.
        endpoint: Option<String>,
    },
}

/// Whether files are served through signed bucket URLs: `false`, `true`, or
/// `{ mime_types, expires_in }` in the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedDownloads {
    Off,
    /// `mime_types` empty signs every type.
    On {
        mime_types: Vec<String>,
        expires_in: Duration,
    },
}

/// One `[storage.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageConfig {
    pub adapter: Adapter,
    /// Put before every key, so several servers or sites can share a bucket.
    pub prefix: Option<String>,
    /// Where the bucket is reached by browsers, for direct file URLs.
    pub public_url: Option<Url>,
    pub client_uploads: bool,
    pub signed_downloads: SignedDownloads,
    /// Signs through the machine's own Azure or Google identity, a request to the cloud
    /// that's tried once at startup (`Storage::check_signing`).
    pub sign_with_identity: bool,
}

impl StorageConfig {
    /// A local directory with nothing else set.
    pub fn local(root: impl Into<PathBuf>) -> Self {
        Self {
            adapter: Adapter::Local { root: root.into() },
            prefix: None,
            public_url: None,
            client_uploads: false,
            signed_downloads: SignedDownloads::Off,
            sign_with_identity: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// A key or name that could leave its place in the store.
    #[error("{0}")]
    BadKey(String),
    #[error(transparent)]
    Store(#[from] object_store::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// This storage can't make signed URLs: it's local, or its credentials can't sign.
    #[error("storage `{0}` can't sign URLs")]
    Unsigned(String),
}

impl StorageError {
    /// Whether the store has no object under the key.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Store(object_store::Error::NotFound { .. }))
    }

    /// Whether a conditional read found the object written again since.
    pub fn is_changed(&self) -> bool {
        matches!(self, Self::Store(object_store::Error::Precondition { .. }))
    }
}

/// An open `[storage.<name>]`.
pub struct Storage {
    name: String,
    store: Arc<dyn ObjectStore>,
    signer: Option<Arc<dyn Signer>>,
    /// An S3 bucket's credentials, which sign a client's `PUT` again with its length.
    s3_credentials: Option<AwsCredentialProvider>,
    config: StorageConfig,
    /// For the requests the store makes no call for (an Azure staging key's delete).
    http: reqwest::Client,
}

/// The store and signer hold the credentials, and some print them: only what's set here.
impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("name", &self.name)
            .field("config", &self.config)
            .field("signs", &self.signer.is_some())
            .finish_non_exhaustive()
    }
}

/// The environment variable a storage's credential comes from, such as
/// `TACHYON_STORAGE__R2__ACCESS_KEY_ID` for `access_key_id` of `[storage.r2]`.
pub fn credential_var(storage: &str, key: &str) -> String {
    format!(
        "TACHYON_STORAGE__{}__{}",
        storage.to_ascii_uppercase(),
        key.to_ascii_uppercase()
    )
}

impl Storage {
    /// Opens storage `name`. A local root is created if missing and canonicalised. Bucket
    /// credentials come only from the environment, `TACHYON_STORAGE__<NAME>__` followed by:
    /// - S3: `ACCESS_KEY_ID`, `SECRET_ACCESS_KEY` and, for temporary ones, `SESSION_TOKEN`;
    /// - Azure: `ACCESS_KEY` (the account key) or `SAS_TOKEN`;
    /// - Google: `SERVICE_ACCOUNT_PATH`, a key file.
    ///
    /// Each can instead name a file holding it, with `_FILE` on the end.
    ///
    /// Without them the machine's own are used (an instance role, a managed identity). A
    /// store with an `endpoint` (R2, MinIO, an emulator) has none, so there they're required.
    /// Signing (`client_uploads`, `signed_downloads`) needs credentials that sign here, with
    /// no request to the cloud: S3 keys or a role, an Azure account key, a Google key file.
    pub fn open(name: &str, c: &StorageConfig) -> Result<Storage, String> {
        Self::open_with(name, c, tachyon_core::env::env_value)
    }

    /// `open`, with `var` reading each environment variable it needs (a credential such as
    /// `TACHYON_STORAGE__AZ__ACCESS_KEY`, or an Azure identity's `AZURE_CLIENT_ID`) in place
    /// of the process's environment, as `env_value` does: how a test opens a bucket without
    /// touching it. No setting reaches it.
    #[doc(hidden)]
    pub fn open_with(
        name: &str,
        c: &StorageConfig,
        var: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Storage, String> {
        let cred =
            |key: &str| var(&credential_var(name, key)).map_err(|e| format!("storage.{name}: {e}"));
        if let Some(prefix) = &c.prefix {
            check_prefix(prefix).map_err(|e| format!("storage.{name}.prefix: {e}"))?;
            // Another storage on the bucket would sweep this one's files as strays.
            if prefix.rsplit('/').next() == Some(STAGING) {
                return Err(format!(
                    "storage.{name}.prefix: `{prefix}` ends in `{STAGING}`, where client uploads wait to be checked; pick another name"
                ));
            }
        }
        let mut s3_credentials = None;
        // Whether the credentials sign, and why not: an `Err` refuses `client_uploads` and
        // `signed_downloads` at startup rather than failing each request. Checked in each
        // arm before its build, which may read the machine's own credentials.
        let (store, signer): (Arc<dyn ObjectStore>, Option<Arc<dyn Signer>>) = match &c.adapter {
            Adapter::Local { root } => {
                no_identity(name, c)?;
                check_signing_config(name, c, Err("local storage can't sign links; use a bucket"))?;
                std::fs::create_dir_all(root).map_err(|e| {
                    format!("storage.{name}.root: can't create {}: {e}", root.display())
                })?;
                let store = LocalFileSystem::new_with_prefix(root)
                    .map_err(|e| format!("storage.{name}.root: {e}"))?
                    // Each file's directory goes once its last object does.
                    .with_automatic_cleanup(true);
                (Arc::new(store), None)
            }
            Adapter::S3 {
                bucket,
                endpoint,
                region,
            } => {
                no_identity(name, c)?;
                check_signing_config(name, c, Ok(()))?;
                let mut b = AmazonS3Builder::new().with_bucket_name(bucket);
                if let Some(raw) = endpoint {
                    // MinIO and similar often run on plain http inside a private network.
                    let url = endpoint_url(name, raw)?;
                    b = b
                        .with_allow_http(url.scheme() == "http")
                        .with_endpoint(trimmed(&url));
                }
                if let Some(region) = region {
                    b = b.with_region(region);
                }
                let (id, secret) = (cred("access_key_id")?, cred("secret_access_key")?);
                // Only AWS itself has an instance role to fall back on; elsewhere a missing
                // key would surface as a metadata-service timeout on every request.
                if endpoint.is_some() && (id.is_none() || secret.is_none()) {
                    return Err(format!(
                        "storage.{name}: set {} and {} in the environment; a bucket with an endpoint needs its keys",
                        credential_var(name, "access_key_id"),
                        credential_var(name, "secret_access_key"),
                    ));
                }
                if let Some(id) = id {
                    b = b.with_access_key_id(id);
                }
                if let Some(secret) = secret {
                    b = b.with_secret_access_key(secret);
                }
                if let Some(token) = cred("session_token")? {
                    b = b.with_token(token);
                }
                let s3 = Arc::new(b.build().map_err(|e| format!("storage.{name}: {e}"))?);
                s3_credentials = Some(s3.credentials().clone());
                (s3.clone(), Some(s3))
            }
            Adapter::Azure {
                container,
                account,
                endpoint,
            } => {
                if account.len() < 3
                    || account.len() > 24
                    || !account
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                {
                    return Err(format!(
                        "storage.{name}.account: an Azure storage account's name is 3 to 24 lowercase letters and digits"
                    ));
                }
                let mut b = MicrosoftAzureBuilder::new()
                    .with_account(account)
                    .with_container_name(container);
                let endpoint = endpoint
                    .as_deref()
                    .map(|raw| endpoint_url(name, raw))
                    .transpose()?;
                if let Some(url) = &endpoint {
                    // Azure signs a resource named after its host's account (the emulator's is
                    // in its path), so on another https host every signed link would be refused.
                    let own = url.host_str().is_some_and(|h| h.contains(account.as_str()));
                    if url.scheme() == "https" && !own && signs_anything(c) {
                        return Err(format!(
                            "storage.{name}.endpoint: signed links need the account's own host, like https://{account}.blob.core.windows.net, or an emulator's http endpoint"
                        ));
                    }
                    // Azurite, the emulator, serves plain http.
                    b = b
                        .with_endpoint(trimmed(url))
                        .with_allow_http(url.scheme() == "http");
                }
                let (key_var, sas_var) = (
                    credential_var(name, "access_key"),
                    credential_var(name, "sas_token"),
                );
                let (key, sas) = (cred("access_key")?, cred("sas_token")?);
                if key.is_some() || sas.is_some() {
                    keyed(name, c)?;
                }
                let signs = match (key, sas) {
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "storage.{name}: set one of {key_var} and {sas_var}, not both"
                        ));
                    }
                    (Some(key), None) => {
                        b = b.with_access_key(key);
                        Ok(())
                    }
                    (None, Some(sas)) => {
                        b = b.with_config(AzureConfigKey::SasKey, sas);
                        Err(format!(
                            "a SAS token can't sign links of its own; set the account key in {key_var} instead"
                        ))
                    }
                    (None, None) if endpoint.is_some() => {
                        return Err(format!(
                            "storage.{name}: set {key_var} or {sas_var} in the environment; an account with an endpoint needs one"
                        ));
                    }
                    // Without a key the machine's own identity is used, which signs only through
                    // a request to Azure: allowed when asked for, and tried at startup.
                    (None, None) => {
                        b = azure_identity(b, &var).map_err(|e| format!("storage.{name}: {e}"))?;
                        match c.sign_with_identity {
                            true => Ok(()),
                            false => Err(format!(
                                "the machine's own Azure identity signs links only through a request to Azure; set the account key in {key_var}, or sign_with_identity = true to sign that way (its role needs generateUserDelegationKey)"
                            )),
                        }
                    }
                };
                check_signing_config(name, c, signs.as_ref().map(|_| ()).map_err(String::as_str))?;
                let az = Arc::new(b.build().map_err(|e| format!("storage.{name}: {e}"))?);
                (az.clone(), signs.ok().map(|()| az as Arc<dyn Signer>))
            }
            Adapter::Gcs { bucket, endpoint } => {
                let endpoint = endpoint
                    .as_deref()
                    .map(|raw| endpoint_url(name, raw))
                    .transpose()?;
                // Google signs for its own host only, whatever host the link points at.
                if let Some(url) = &endpoint
                    && url.scheme() == "https"
                    && url.host_str() != Some("storage.googleapis.com")
                    && signs_anything(c)
                {
                    return Err(format!(
                        "storage.{name}.endpoint: signed links need Google's own host, https://storage.googleapis.com, or an emulator's http endpoint"
                    ));
                }
                // Always set, so a key file's own `gcs_base_url` can't send requests elsewhere.
                let base = endpoint
                    .as_ref()
                    .map_or_else(|| GCS_BASE.to_owned(), trimmed);
                let mut b = GoogleCloudStorageBuilder::new()
                    .with_bucket_name(bucket)
                    .with_base_url(&base);
                if let Some(url) = &endpoint {
                    // fake-gcs-server, the emulator, serves plain http.
                    b = b.with_client_options(
                        object_store::ClientOptions::new().with_allow_http(url.scheme() == "http"),
                    );
                }
                let path_var = credential_var(name, "service_account_path");
                let signs = match cred("service_account_path")? {
                    Some(path) => {
                        keyed(name, c)?;
                        let key = gcs_key_file(&path)
                            .map_err(|e| format!("storage.{name}: {path_var}: {e}"))?;
                        if key
                            .base_url
                            .is_some_and(|u| u.trim_end_matches('/') != base)
                        {
                            return Err(format!(
                                "storage.{name}: the key file in {path_var} names a gcs_base_url other than this storage's endpoint; set endpoint to it, or take it out of the file"
                            ));
                        }
                        if key.disable_oauth && endpoint.is_none() {
                            return Err(format!(
                                "storage.{name}: the key file in {path_var} sets disable_oauth, which is for an emulator; set endpoint to the emulator's address"
                            ));
                        }
                        b = b.with_service_account_path(path);
                        match key.disable_oauth {
                            false => Ok(()),
                            true => Err(format!(
                                "the key file in {path_var} sets disable_oauth, so it has no key to sign with"
                            )),
                        }
                    }
                    None if endpoint.is_some() => {
                        return Err(format!(
                            "storage.{name}: set {path_var} in the environment; a bucket with an endpoint needs its key file"
                        ));
                    }
                    // The machine's own credentials may sign only through Google's IAM API, and
                    // only when granted that too: allowed when asked for, and tried at startup.
                    None if c.sign_with_identity => Ok(()),
                    None => Err(format!(
                        "the machine's own Google credentials may sign links only through Google's IAM API; set a service account key file's path in {path_var}, or sign_with_identity = true to sign that way (it needs iam.serviceAccounts.signBlob)"
                    )),
                };
                check_signing_config(name, c, signs.as_ref().map(|_| ()).map_err(String::as_str))?;
                let gcs = Arc::new(b.build().map_err(|e| format!("storage.{name}: {e}"))?);
                (gcs.clone(), signs.ok().map(|()| gcs as Arc<dyn Signer>))
            }
        };
        let mut storage = Self::with_store(name, store, signer, c.clone());
        storage.s3_credentials = s3_credentials;
        Ok(storage)
    }

    /// `self` signing URLs with `s`: how a test stands a local store in for a bucket. No
    /// setting reaches it.
    #[doc(hidden)]
    pub fn with_signer(mut self, s: Arc<dyn Signer>) -> Storage {
        self.signer = Some(s);
        self
    }

    /// Storage over a store opened elsewhere, such as one a test wraps.
    pub fn with_store(
        name: &str,
        store: Arc<dyn ObjectStore>,
        signer: Option<Arc<dyn Signer>>,
        config: StorageConfig,
    ) -> Storage {
        Storage {
            name: name.to_owned(),
            store,
            signer,
            s3_credentials: None,
            config,
            // Unlike `SafeFetch`, this reaches the operator's own store, as object_store's
            // client does, proxies included.
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()
                .expect("an HTTP client without a proxy or TLS options builds"),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn config(&self) -> &StorageConfig {
        &self.config
    }

    /// Signs bucket URLs; `None` for local storage and credentials that can't sign.
    pub fn signer(&self) -> Option<&Arc<dyn Signer>> {
        self.signer.as_ref()
    }

    pub fn is_local(&self) -> bool {
        matches!(self.config.adapter, Adapter::Local { .. })
    }

    /// Whether a client may put files here itself (`client_uploads`, and a store that
    /// signs).
    pub fn takes_client_uploads(&self) -> bool {
        self.config.client_uploads && self.signer.is_some()
    }

    /// Whether it signs links, so may have taken client uploads, now or before
    /// `client_uploads` was turned off: what its staging area may hold.
    pub fn may_hold_staging(&self) -> bool {
        self.signer.is_some()
    }

    /// How long a signed link to a file of type `mime` lasts, when this storage serves
    /// that type through signed links (`signed_downloads`).
    pub fn signs(&self, mime: &str) -> Option<Duration> {
        match &self.config.signed_downloads {
            SignedDownloads::On {
                mime_types,
                expires_in,
            } if self.signer.is_some() && tachyon_core::uploads::mime_allowed(mime_types, mime) => {
                Some(*expires_in)
            }
            _ => None,
        }
    }

    /// Whether any file here is served through signed links, so none may have a public
    /// bucket URL.
    pub fn signs_any(&self) -> bool {
        matches!(self.config.signed_downloads, SignedDownloads::On { .. })
    }

    /// With `sign_with_identity`, signs one link through the machine's identity, as startup
    /// does before serving: a grant that's missing stops the server there, not each request.
    pub async fn check_signing(&self) -> Result<(), String> {
        if !self.config.sign_with_identity || !(self.config.client_uploads || self.signs_any()) {
            return Ok(());
        }
        let grant = match self.config.adapter {
            Adapter::Azure { .. } => {
                "Microsoft.Storage/storageAccounts/blobServices/generateUserDelegationKey/action on the storage account, as the Storage Blob Delegator role does"
            }
            Adapter::Gcs { .. } => {
                "iam.serviceAccounts.signBlob on itself, as the Service Account Token Creator role does"
            }
            // No identity of theirs signs; `open` refuses the setting for them.
            Adapter::Local { .. } | Adapter::S3 { .. } => return Ok(()),
        };
        let probe = format!("{STAGING}/signing-check");
        match self.presign_get(&probe, Duration::from_secs(60)).await {
            Ok(_) => Ok(()),
            Err(e) => Err(format!(
                "storage.{}.sign_with_identity: the machine's identity couldn't sign a link ({e}); grant it {grant}",
                self.name
            )),
        }
    }

    fn signer_or_refuse(&self) -> Result<&Arc<dyn Signer>, StorageError> {
        self.signer
            .as_ref()
            .ok_or_else(|| StorageError::Unsigned(self.name.clone()))
    }

    /// A URL a client `PUT`s a file of type `mime`, `size` bytes, to at `key`, for
    /// `expires`. What `put_headers` gives, Azure's aside, is signed: a `PUT` without it,
    /// or of another type, is refused by the bucket. On S3 the length is signed as well, so
    /// the bucket refuses a body of any other size; GCS holds it to at most `size`.
    pub async fn presign_put(
        &self,
        key: &str,
        mime: &str,
        size: u64,
        expires: Duration,
    ) -> Result<Url, StorageError> {
        let signer = self.signer_or_refuse()?;
        HeaderValue::from_str(mime)
            .map_err(|_| StorageError::BadKey(format!("`{mime}` isn't a content type")))?;
        // A SAS signs no headers, so Azure can't hold the client to the type; the server's
        // check of the bytes after the put is what does.
        if matches!(self.config.adapter, Adapter::Azure { .. }) {
            return Ok(signer
                .signed_url(Method::PUT, &self.key(key)?, expires)
                .await?);
        }
        let mut options = SignedUrlOptions::default();
        let headers = self.put_headers(mime, size);
        for (name, value) in &headers {
            let value = value.as_str().unwrap_or_default();
            let value = HeaderValue::from_str(value)
                .map_err(|_| StorageError::BadKey(format!("`{value}` isn't a header value")))?;
            let name = object_store::signer::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| StorageError::BadKey(format!("`{name}` isn't a header name")))?;
            options = options.with_signed_header(name, value);
        }
        let url = signer
            .signed_url_opts(Method::PUT, &self.key(key)?, expires, &options)
            .await?;
        if !matches!(self.config.adapter, Adapter::S3 { .. }) {
            return Ok(url);
        }
        // object_store won't sign `content-length`, so the URL is signed again with it.
        let credentials = self
            .s3_credentials
            .as_ref()
            .ok_or_else(|| StorageError::Unsigned(self.name.clone()))?;
        let credential = credentials.get_credential().await?;
        let mut signed: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
            .collect();
        signed.push(("content-length".into(), size.to_string()));
        Ok(sigv4_presigned("PUT", url, signed, &credential))
    }

    /// A URL that fetches `key` for `expires`.
    pub async fn presign_get(&self, key: &str, expires: Duration) -> Result<Url, StorageError> {
        let signer = self.signer_or_refuse()?;
        Ok(signer
            .signed_url(Method::GET, &self.key(key)?, expires)
            .await?)
    }

    /// The headers a client sends with its `PUT` to a `presign_put` URL for a file of type
    /// `mime`, `size` bytes.
    pub fn put_headers(&self, mime: &str, size: u64) -> serde_json::Map<String, serde_json::Value> {
        let mut headers = serde_json::Map::new();
        headers.insert("content-type".into(), mime.into());
        // Azure's Put Blob refuses a request that doesn't say which kind of blob it makes.
        if matches!(self.config.adapter, Adapter::Azure { .. }) {
            // shortcut: a SAS signs no headers and caps no size, so the type, a download-only
            // staging object and the size rest on the claim's checks (an oversize blob is
            // deleted and refused there), until Azure signs them.
            headers.insert("x-ms-blob-type".into(), "BlockBlob".into());
            return headers;
        }
        // A public bucket never serves what a client put inline, whatever its type.
        headers.insert("content-disposition".into(), "attachment".into());
        // S3 signs the length in `presign_put`; a client's own HTTP stack sends it.
        if matches!(self.config.adapter, Adapter::Gcs { .. }) {
            headers.insert(
                "x-goog-content-length-range".into(),
                format!("0,{size}").into(),
            );
        }
        headers
    }

    /// `key` under this storage's prefix, refused if it could leave it.
    fn key(&self, key: &str) -> Result<Key, StorageError> {
        let full = match &self.config.prefix {
            Some(p) => format!("{p}/{key}"),
            None => key.to_owned(),
        };
        checked(&full)
    }

    /// Streams the file at `from` to `key`, in parts when it's big. Returns its size.
    pub async fn put_file(&self, key: &str, from: &Path, mime: &str) -> Result<u64, StorageError> {
        let key = self.key(key)?;
        let mut file = tokio::fs::File::open(from).await?;
        let attributes = attributes(&key, mime);
        let mut out = BufWriter::new(self.store.clone(), key);
        // The local store can't keep attributes; the type is known from the files table.
        if !self.is_local() {
            out = out.with_attributes(attributes);
        }
        match tokio::io::copy(&mut file, &mut out).await {
            // A writer that began shutting down can't be aborted (`abort` panics then), so
            // parts a failed completion leaves are the bucket's lifecycle rule's to expire.
            Ok(n) => out.shutdown().await.map(|()| n).map_err(Into::into),
            Err(e) => {
                // Leaves no half-made multipart upload behind; the copy's error matters more.
                let _ = out.abort().await;
                Err(e.into())
            }
        }
    }

    /// Whether the object at `key` is already stored with the disposition `put_file` gives
    /// a file of type `mime` now, read from its first byte. An empty object can't be read
    /// so, and is an error: stored again, it costs nothing.
    pub async fn stored_as(&self, key: &str, mime: &str) -> Result<bool, StorageError> {
        let want = attributes(&self.key(key)?, mime);
        let got = self.get_range(key, Some(0..1)).await?;
        let disposition = |a: &Attributes| {
            a.get(&Attribute::ContentDisposition)
                .map(|v| v.as_ref().to_owned())
        };
        Ok(disposition(&got.attributes) == disposition(&want))
    }

    /// `key`, or the bytes of it in `range`.
    pub async fn get_range(
        &self,
        key: &str,
        range: Option<Range<u64>>,
    ) -> Result<GetResult, StorageError> {
        self.get_range_if(key, range, None).await
    }

    /// `get_range`, only while the object's ETag is `if_match` (when given): an object
    /// written again since is `is_changed`.
    pub async fn get_range_if(
        &self,
        key: &str,
        range: Option<Range<u64>>,
        if_match: Option<String>,
    ) -> Result<GetResult, StorageError> {
        let mut options = GetOptions::new().with_range(range.map(GetRange::Bounded));
        options.if_match = if_match;
        Ok(self.store.get_opts(&self.key(key)?, options).await?)
    }

    pub async fn head(&self, key: &str) -> Result<ObjectMeta, StorageError> {
        Ok(self.store.head(&self.key(key)?).await?)
    }

    pub async fn copy(&self, from: &str, to: &str) -> Result<(), StorageError> {
        let (from, to) = (self.key(from)?, self.key(to)?);
        // Azure's Copy Blob may answer before the copy is done, and nothing waits on it.
        // Streamed through here instead, the copy is whole when this returns.
        if matches!(self.config.adapter, Adapter::Azure { .. }) {
            return self.copy_streamed(&from, to).await;
        }
        Ok(self.store.copy(&from, &to).await?)
    }

    /// Reads `from` and writes it to `to` with its attributes, held a part at a time, as
    /// `put_file` holds a file.
    async fn copy_streamed(&self, from: &Key, to: Key) -> Result<(), StorageError> {
        use futures_util::TryStreamExt;
        let got = self.store.get(from).await?;
        let mut out =
            BufWriter::new(self.store.clone(), to).with_attributes(got.attributes.clone());
        let mut chunks = got.into_stream();
        let copied = async {
            while let Some(chunk) = chunks.try_next().await? {
                out.put(chunk).await?;
            }
            Ok::<_, object_store::Error>(())
        }
        .await;
        match copied {
            Ok(()) => out.shutdown().await.map_err(Into::into),
            Err(e) => {
                let _ = out.abort().await;
                Err(e.into())
            }
        }
    }

    /// The staging keys (`staging_key`'s shape, nothing else) in this storage's staging
    /// area, last written before `before`. One level only: whatever is nested under it isn't
    /// a staging key, so isn't for a sweep.
    pub async fn staging_before(
        &self,
        before: std::time::SystemTime,
    ) -> Result<Vec<String>, StorageError> {
        let listed = self
            .store
            .list_with_delimiter(Some(&self.key(STAGING)?))
            .await?;
        let strip = self.config.prefix.as_ref().map(|p| format!("{p}/"));
        let before = epoch_secs(before);
        Ok(listed
            .objects
            .into_iter()
            .filter(|m| m.last_modified.timestamp() < before)
            .map(|m| {
                let key = m.location.as_ref();
                strip
                    .as_deref()
                    .and_then(|p| key.strip_prefix(p))
                    .unwrap_or(key)
                    .to_owned()
            })
            .filter(|k| is_staging_key(k))
            .collect::<Vec<_>>())
        .map(|mut keys| {
            // In one order whatever the store lists in, as buckets list.
            keys.sort_unstable();
            keys
        })
    }

    /// Deletes staging key `key`, however a client left it. On Azure the upload link's write
    /// permission also lets a client lease or snapshot the blob, either of which a plain
    /// delete is refused for: so any lease is broken first, and snapshots go with it.
    pub async fn delete_staging(&self, key: &str) -> Result<(), StorageError> {
        if !matches!(self.config.adapter, Adapter::Azure { .. }) || self.signer.is_none() {
            return self.delete(key).await;
        }
        let failed = |source: String| {
            StorageError::Store(object_store::Error::Generic {
                store: "MicrosoftAzure",
                source: source.into(),
            })
        };
        let [lease, delete] = self.staging_delete_requests(key).await?;
        for (request, step) in [(lease, "break the lease on"), (delete, "delete")] {
            let res = self
                .http
                .execute(request)
                .await
                .map_err(|e| failed(format!("can't {step} `{key}`: {}", e.without_url())))?;
            match res.status().as_u16() {
                200..=299 => {}
                404 => return Ok(()),
                // A blob with no lease has none to break.
                409 if step.starts_with("break") => {}
                status => {
                    return Err(failed(format!(
                        "can't {step} `{key}`: Azure answered {status}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The two requests `delete_staging` sends on Azure, each signed for `key` alone and
    /// for a minute: a lease break taking effect at once, then a delete with snapshots.
    #[doc(hidden)]
    pub async fn staging_delete_requests(
        &self,
        key: &str,
    ) -> Result<[reqwest::Request; 2], StorageError> {
        if !matches!(self.config.adapter, Adapter::Azure { .. }) {
            return Err(StorageError::BadKey(format!(
                "storage `{}` isn't Azure's; its staging keys delete as any key does",
                self.name
            )));
        }
        let signer = self.signer_or_refuse()?;
        let path = self.key(key)?;
        let minute = Duration::from_secs(60);
        // A SAS's `w` covers Lease Blob; the operation itself goes outside the signature.
        let mut lease = signer.signed_url(Method::PUT, &path, minute).await?;
        lease.query_pairs_mut().append_pair("comp", "lease");
        let delete = signer.signed_url(Method::DELETE, &path, minute).await?;
        let build = |r: reqwest::RequestBuilder| {
            r.build()
                .map_err(|e| StorageError::BadKey(format!("can't build a request: {e}")))
        };
        Ok([
            build(
                self.http
                    .put(lease)
                    .header("x-ms-lease-action", "break")
                    .header("x-ms-lease-break-period", "0")
                    .header("content-length", "0"),
            )?,
            build(
                self.http
                    .delete(delete)
                    .header("x-ms-delete-snapshots", "include"),
            )?,
        ])
    }

    /// Deletes `key`. One that isn't there is already deleted.
    pub async fn delete(&self, key: &str) -> Result<(), StorageError> {
        match self.store.delete(&self.key(key)?).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Where a browser can fetch `key` straight from the bucket, when `public_url` is set.
    pub fn public_url(&self, key: &str) -> Option<String> {
        let mut url = self.config.public_url.clone()?;
        let key = self.key(key).ok()?;
        // Each segment percent-encoded, so `#`, `%` or a space in a name stays in the path.
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(key.as_ref().split('/'));
        Some(url.into())
    }

    /// The origins a browser loads this storage's files from: the `public_url`'s, and
    /// where its signed links point. Read from the config alone, so it's the same
    /// offline; local storage has none, as the page's own origin covers it.
    pub fn browser_origins(&self) -> Vec<String> {
        // `open` ran `endpoint_url` on each endpoint, so it parses and is http(s).
        let origin = |raw: &str| {
            Url::parse(raw)
                .ok()
                .map(|u| u.origin().ascii_serialization())
        };
        // The config's `public_url` is http(s) only (tachyon/src/config.rs), so no opaque "null".
        let mut out: Vec<String> = self
            .config
            .public_url
            .iter()
            .map(|u| u.origin().ascii_serialization())
            .collect();
        match &self.config.adapter {
            Adapter::Local { .. } => {}
            Adapter::S3 {
                bucket,
                endpoint,
                region,
            } => match endpoint {
                Some(e) => out.extend(origin(e)),
                None => {
                    // object_store's default when no region is set.
                    let region = region.as_deref().unwrap_or("us-east-1");
                    out.push(format!("https://{bucket}.s3.{region}.amazonaws.com"));
                    out.push(format!("https://s3.{region}.amazonaws.com"));
                }
            },
            Adapter::Azure {
                account, endpoint, ..
            } => match endpoint {
                Some(e) => out.extend(origin(e)),
                None => out.push(format!("https://{account}.blob.core.windows.net")),
            },
            Adapter::Gcs { endpoint, .. } => match endpoint {
                Some(e) => out.extend(origin(e)),
                None => out.extend(origin(GCS_BASE)),
            },
        }
        out.sort();
        out.dedup();
        out
    }
}

/// The longest a signed link may last: what S3 itself allows.
pub const MAX_SIGNED: Duration = Duration::from_secs(7 * 24 * 3600);

/// Signing needs credentials that sign: a storage told to sign without them is a mistake
/// to catch at startup (`signs` says why not), as is a link meant to outlast what a bucket
/// signs, or what an Azure identity signs without a call to Azure each time.
fn check_signing_config(
    name: &str,
    c: &StorageConfig,
    signs: Result<(), &str>,
) -> Result<(), String> {
    if let Err(why) = signs {
        if c.client_uploads {
            return Err(format!("storage.{name}.client_uploads: {why}"));
        }
        if matches!(c.signed_downloads, SignedDownloads::On { .. }) {
            return Err(format!("storage.{name}.signed_downloads: {why}"));
        }
    }
    if let SignedDownloads::On { expires_in, .. } = &c.signed_downloads {
        if *expires_in > MAX_SIGNED || expires_in.is_zero() {
            return Err(format!(
                "storage.{name}.signed_downloads.expires_in: a link lasts between a second and 7 days"
            ));
        }
        // object_store keeps an Azure identity's delegation key only for links this short;
        // past it, every link would be a call to Azure, which Azure throttles. The flag is
        // refused beside a key (`keyed`), so here the identity is what signs.
        if c.sign_with_identity
            && matches!(c.adapter, Adapter::Azure { .. })
            && *expires_in > IDENTITY_SIGNED
        {
            return Err(format!(
                "storage.{name}.signed_downloads.expires_in: a link signed through the machine's Azure identity lasts 2 h at most, as a longer one costs a call to Azure each time; shorten it, or sign with the account key"
            ));
        }
    }
    Ok(())
}

/// The longest link an Azure identity signs without asking Azure for a key each time.
pub const IDENTITY_SIGNED: Duration = Duration::from_secs(2 * 3600);

/// `sign_with_identity` on a local or S3 storage, which have no such identity, is a mistake.
fn no_identity(name: &str, c: &StorageConfig) -> Result<(), String> {
    match c.sign_with_identity {
        true => Err(format!(
            "storage.{name}.sign_with_identity: only an Azure or Google storage signs through the machine's own identity"
        )),
        false => Ok(()),
    }
}

/// `sign_with_identity` with a key or SAS set, where the identity signs nothing.
fn keyed(name: &str, c: &StorageConfig) -> Result<(), String> {
    match c.sign_with_identity {
        true => Err(format!(
            "storage.{name}.sign_with_identity: it's only for a storage with no key, which signs through the machine's own identity; this one has a key in the environment, so take it out"
        )),
        false => Ok(()),
    }
}

/// Whether `c` signs anything: client uploads or signed downloads.
fn signs_anything(c: &StorageConfig) -> bool {
    c.client_uploads || matches!(c.signed_downloads, SignedDownloads::On { .. })
}

/// Where Google Cloud Storage is reached when no `endpoint` says otherwise.
const GCS_BASE: &str = "https://storage.googleapis.com";

/// A store's `endpoint`: an http or https URL carrying no user, password, query or
/// fragment. Nothing of it is echoed, as a user or password in it would be a secret.
fn endpoint_url(name: &str, raw: &str) -> Result<Url, String> {
    let bad = |why: &str| Err(format!("storage.{name}.endpoint: {why}"));
    let Ok(url) = Url::parse(raw) else {
        return bad("isn't a URL; give a full address, like https://host:port");
    };
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return bad("has to be an http:// or https:// address with a host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return bad("can't carry a user or password; credentials come only from the environment");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return bad("can't carry a query or a fragment, which would go into every link");
    }
    Ok(url)
}

/// `url` as a store takes it: without a trailing `/`.
fn trimmed(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

/// The environment variables of an Azure identity: a user-assigned managed identity
/// (`AZURE_CLIENT_ID`, `AZURE_OBJECT_ID`, `AZURE_MSI_RESOURCE_ID`, `IDENTITY_ENDPOINT`) or
/// workload identity, as AKS sets it (`AZURE_CLIENT_ID`, `AZURE_TENANT_ID`,
/// `AZURE_FEDERATED_TOKEN_FILE`, `AZURE_AUTHORITY_HOST`). Unlike the builder's `from_env`,
/// nothing else: no key, token, endpoint or emulator switch, which would sign as another
/// credential or move the links' host.
fn azure_identity(
    mut b: MicrosoftAzureBuilder,
    var: &impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<MicrosoftAzureBuilder, String> {
    for name in [
        "AZURE_CLIENT_ID",
        "AZURE_TENANT_ID",
        "AZURE_FEDERATED_TOKEN_FILE",
        "AZURE_AUTHORITY_HOST",
        "AZURE_OBJECT_ID",
        "AZURE_MSI_RESOURCE_ID",
        "AZURE_MSI_ENDPOINT",
    ] {
        if let (Some(value), Ok(key)) = (var(name)?, name.to_ascii_lowercase().parse()) {
            b = b.with_config(key, value);
        }
    }
    if let Some(endpoint) = var("IDENTITY_ENDPOINT")? {
        b = b.with_msi_endpoint(endpoint);
    }
    Ok(b)
}

/// What of a service account key file the storage checks itself.
struct GcsKeyFile {
    /// An emulator's: the key is never read, so nothing is signed with it.
    disable_oauth: bool,
    /// Where the file would send every request in place of Google.
    base_url: Option<String>,
}

/// Reads the key file at `path`. Its other fields are the store's to check.
fn gcs_key_file(path: &str) -> Result<GcsKeyFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("can't read {path}: {e}"))?;
    let key: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{path} isn't a key file: {e}"))?;
    Ok(GcsKeyFile {
        disable_oauth: key.get("disable_oauth") == Some(&serde_json::Value::Bool(true)),
        base_url: key
            .get("gcs_base_url")
            .and_then(|u| u.as_str())
            .map(str::to_owned),
    })
}

/// `t` in whole seconds since the epoch, as object times are compared.
fn epoch_secs(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Whether every `/`-separated segment of `path` is a plain name: none empty, `.` or
/// `..`, and no NUL or backslash anywhere. Keys, a storage's `prefix` and a collection's
/// `staticDir` all follow it.
fn plain_segments(path: &str) -> bool {
    !path.contains(['\0', '\\'])
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
}

/// A key prefix (a storage's `prefix`, a collection's `staticDir`): plain segments, such as
/// `media/images`.
pub fn check_prefix(prefix: &str) -> Result<(), String> {
    if plain_segments(prefix) && Key::parse(prefix).is_ok_and(|k| k.as_ref() == prefix) {
        Ok(())
    } else {
        Err(format!(
            "`{prefix}` has to be a relative path of plain names, like media/images: no empty, `.` or `..` parts, no leading or trailing /, and no backslash"
        ))
    }
}

/// `url`, an S3 query-signed (SigV4) URL for `method`, signed again by `credential` over
/// `headers` (lowercase names; `host` is added), keeping its date, expiry and scope: what
/// AWS's "authenticating requests using query parameters" describes, for headers
/// object_store won't sign.
fn sigv4_presigned(
    method: &str,
    mut url: Url,
    mut headers: Vec<(String, String)>,
    credential: &AwsCredential,
) -> Url {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::{Digest, Sha256};
    let hmac = |key: &[u8], data: &[u8]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    };
    // RFC 3986's unreserved characters stay; every other byte is `%XX`.
    let encode = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let host = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
    headers.push(("host".into(), host));
    headers.sort();
    let signed = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    };
    let date = param("X-Amz-Date");
    // The scope is the credential's last four parts: a key id may itself hold `/`.
    let credential_param = param("X-Amz-Credential");
    let mut parts: Vec<&str> = credential_param.rsplitn(5, '/').take(4).collect();
    parts.reverse();
    let scope = parts.join("/");
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            !matches!(
                k.as_ref(),
                "X-Amz-Credential"
                    | "X-Amz-SignedHeaders"
                    | "X-Amz-Security-Token"
                    | "X-Amz-Signature"
            )
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.push((
        "X-Amz-Credential".into(),
        format!("{}/{scope}", credential.key_id),
    ));
    pairs.push(("X-Amz-SignedHeaders".into(), signed.clone()));
    if let Some(token) = &credential.token {
        pairs.push(("X-Amz-Security-Token".into(), token.clone()));
    }
    let mut query: Vec<(String, String)> =
        pairs.iter().map(|(k, v)| (encode(k), encode(v))).collect();
    query.sort();
    let query = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical_headers: String = headers
        .iter()
        // Trimmed, with each inner run of whitespace one space, as SigV4 has it.
        .map(|(k, v)| {
            format!(
                "{k}:{}\n",
                v.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        })
        .collect();
    // S3's path is encoded once, as the URL already has it.
    let request = format!(
        "{method}\n{}\n{query}\n{canonical_headers}\n{signed}\nUNSIGNED-PAYLOAD",
        url.path()
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        hex::encode(Sha256::digest(request.as_bytes()))
    );
    // The scope is date/region/service/aws4_request: the key's derivation, in order.
    let key = parts.iter().fold(
        format!("AWS4{}", credential.secret_key).into_bytes(),
        |key, part| hmac(&key, part.as_bytes()),
    );
    let signature = hex::encode(hmac(&key, to_sign.as_bytes()));
    url.query_pairs_mut()
        .clear()
        .extend_pairs(&pairs)
        .append_pair("X-Amz-Signature", &signature);
    url
}

/// `key` as a store path, refused unless every segment is a plain name.
fn checked(key: &str) -> Result<Key, StorageError> {
    let bad = || StorageError::BadKey(format!("`{key}` isn't a safe storage key"));
    if !plain_segments(key) {
        return Err(bad());
    }
    let parsed = Key::parse(key).map_err(|_| bad())?;
    // Parsing may normalise; a key that changed isn't the one asked for.
    if parsed.as_ref() != key {
        return Err(bad());
    }
    Ok(parsed)
}

/// What a bucket serves object `key` of type `mime` with. A bucket's own URL carries none
/// of the file route's sandbox, so whatever the route sandboxes is a download there, a
/// sanitised SVG too, as the file route serves it.
fn attributes(key: &Key, mime: &str) -> Attributes {
    let mut a = Attributes::new();
    a.insert(Attribute::ContentType, mime.to_owned().into());
    if sandboxed(mime) {
        let name = key.filename().unwrap_or_default();
        a.insert(
            Attribute::ContentDisposition,
            content_disposition("attachment", name).into(),
        );
    }
    a
}

/// The key of an uploaded original: `{staticDir}/{collection}/{file id}/{filename}`, without
/// the first part when the collection sets no `staticDir`. Sizes go under the same prefix.
/// A name or directory that could climb out of it is refused.
pub fn object_key(
    static_dir: Option<&str>,
    collection: &str,
    file: Uuid,
    filename: &str,
) -> Result<String, StorageError> {
    if filename.contains(['/', '\\', '\0']) || filename == ".." || filename == "." {
        return Err(StorageError::BadKey(format!(
            "`{filename}` isn't a safe file name"
        )));
    }
    let key = match static_dir {
        Some(dir) => format!("{dir}/{collection}/{file}/{filename}"),
        None => format!("{collection}/{file}/{filename}"),
    };
    checked(&key)?;
    Ok(key)
}

/// The one directory of a storage, under its `prefix`, that clients put files in before the
/// server checks them. A file's own keys are `{collection}/{file id}/…` (or under a
/// `staticDir`), which never begin with it, so no file is stored, served or linked there,
/// and one bucket lifecycle rule on it covers every collection.
pub const STAGING: &str = "_staging";

/// A new key in `STAGING`: `_staging/{random}`.
pub fn staging_key() -> String {
    format!("{STAGING}/{}", Uuid::new_v4())
}

/// Whether `key` is exactly what `staging_key` makes: `_staging/` and a UUID, nothing after.
pub fn is_staging_key(key: &str) -> bool {
    key.strip_prefix(STAGING)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|id| !id.contains('/') && Uuid::try_parse(id).is_ok())
}

/// Every open storage by name. There's always a `default`.
#[derive(Debug)]
pub struct Storages(pub HashMap<String, Arc<Storage>>);

/// Where `default` is when the config names none.
pub const DEFAULT_ROOT: &str = "./uploads";

impl Storages {
    /// Opens each of `configs`, adding `default` (local, `./uploads`) unless it's there.
    pub fn open(configs: &BTreeMap<String, StorageConfig>) -> Result<Self, String> {
        let mut all = HashMap::new();
        for (name, c) in configs {
            all.insert(name.clone(), Arc::new(Storage::open(name, c)?));
        }
        if !all.contains_key("default") {
            let c = StorageConfig::local(DEFAULT_ROOT);
            all.insert("default".into(), Arc::new(Storage::open("default", &c)?));
        }
        Ok(Self(all))
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Storage>> {
        self.0.get(name)
    }

    /// Every storage's `browser_origins`, sorted and without repeats. Worked out once at
    /// startup, as the config doesn't change.
    pub fn browser_origins(&self) -> BTreeSet<String> {
        self.0.values().flat_map(|s| s.browser_origins()).collect()
    }

    /// `Storage::check_signing` on each: the first that fails.
    pub async fn check_signing(&self) -> Result<(), String> {
        for storage in self.0.values() {
            storage.check_signing().await?;
        }
        Ok(())
    }
}

impl Default for Storages {
    /// Only `default`, in `./uploads`, created if missing.
    fn default() -> Self {
        Self::open(&BTreeMap::new()).expect("./uploads can be created")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's own worked example of a presigned `GET` ("Authenticating Requests: Using Query
    /// Parameters"), re-signed from a URL with a wrong signature and key: the derivation,
    /// canonical request and encoding are SigV4's.
    #[test]
    fn sigv4_matches_aws_example() {
        let credential = AwsCredential {
            key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            token: None,
        };
        let url = Url::parse(
            "https://examplebucket.s3.amazonaws.com/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=OTHER%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\
             &X-Amz-Signature=00",
        )
        .unwrap();
        let signed = sigv4_presigned("GET", url, Vec::new(), &credential);
        let q = |name: &str| {
            signed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(
            q("X-Amz-Signature").as_deref(),
            Some("aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404")
        );
        assert_eq!(
            q("X-Amz-Credential").as_deref(),
            Some("AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request")
        );
        assert_eq!(
            signed
                .query_pairs()
                .filter(|(k, _)| k == "X-Amz-Signature")
                .count(),
            1
        );
    }

    /// `url` re-signed for `method` over `headers` by key `id`, `secret` and `token`: its
    /// one signature.
    fn signature(
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        (id, secret, token): (&str, &str, Option<&str>),
    ) -> String {
        let credential = AwsCredential {
            key_id: id.into(),
            secret_key: secret.into(),
            token: token.map(Into::into),
        };
        let headers = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let signed = sigv4_presigned(method, Url::parse(url).unwrap(), headers, &credential);
        let mut found = signed
            .query_pairs()
            .filter(|(k, _)| k == "X-Amz-Signature")
            .map(|(_, v)| v.into_owned());
        let sig = found.next().unwrap();
        assert!(found.next().is_none(), "one signature");
        sig
    }

    /// A query object_store would give for key `id` in `region` at `base`, signed wrongly.
    fn presigned(base: &str, id: &str, region: &str) -> String {
        format!(
            "{base}?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential={}%2F20261228%2F{region}%2Fs3%2Faws4_request\
             &X-Amz-Date=20261228T094351Z&X-Amz-Expires=600\
             &X-Amz-SignedHeaders=content-disposition%3Bcontent-length%3Bcontent-type%3Bhost\
             &X-Amz-Signature=00",
            id.replace('/', "%2F")
        )
    }

    /// Known answers from AWS's own SDK signer (botocore's `S3SigV4QueryAuth`) for a put with
    /// its length signed: plain keys, a session token (signed into the query), a path-style
    /// host with its port, a key id holding `/`, and a value with inner runs of spaces.
    #[test]
    fn sigv4_matches_the_aws_sdk() {
        let aws = (
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            None,
        );
        let png = [
            ("content-type", "image/png"),
            ("content-disposition", "attachment"),
            ("content-length", "10"),
        ];
        let vhost = "https://examplebucket.s3.amazonaws.com/_staging/abc";
        // Signed from a URL naming another key id: the credential is the one given.
        assert_eq!(
            signature("PUT", &presigned(vhost, "OTHER", "us-east-1"), &png, aws),
            "e466c7b799d720e1226f533212ea56ed502456f4130370403260b53b5a760c3d"
        );
        let token = "IQoJb3JpZ2luX2Vj//////////wEaCXVzLWVhc3QtMSJHMEUCIQ+abc/def==";
        assert_eq!(
            signature(
                "PUT",
                &presigned(
                    "https://b.s3.eu-west-2.amazonaws.com/p/_staging/x",
                    "ASIAEXAMPLE",
                    "eu-west-2"
                ),
                &[
                    ("content-type", "application/vnd.foo+json"),
                    ("content-disposition", "attachment"),
                    ("content-length", "18446744073709551615"),
                ],
                ("ASIAEXAMPLE", "se/cr+et=", Some(token)),
            ),
            "8d4f49511957df749a90b1bcb27c778a78dd69c42f610103d940e0d18436dd52"
        );
        let mut empty = png;
        empty[2].1 = "0";
        assert_eq!(
            signature(
                "PUT",
                &presigned(
                    "http://127.0.0.1:9000/tachyon/_staging/abc",
                    "tachyon",
                    "us-east-1"
                ),
                &empty,
                ("tachyon", "tachyon-secret", None),
            ),
            "b1bc99b5383e1bdc6c0488b993c3a304bdbd893cb6efb3854f88513f1d2efab1"
        );
        assert_eq!(
            signature(
                "PUT",
                &presigned(vhost, "team/key", "us-east-1"),
                &png,
                ("team/key", aws.1, None)
            ),
            "56e8e3b80f64bdbd9d4cca5b20a0bc51dccc7f46e8a22aafbf0032b3bf9e6ffb"
        );
        let mut spaced = png;
        spaced[1].1 = "attachment;  filename=\"a   b\"";
        assert_eq!(
            signature("PUT", &presigned(vhost, aws.0, "us-east-1"), &spaced, aws),
            "bfe15c78b838bd6f0442d3ad0d149b63edba16f29986757f0d202924a544f120"
        );
    }

    /// A key id holding `/` keeps the scope's four parts after it, and a session token is
    /// carried in the query.
    #[test]
    fn the_credential_and_token_are_carried() {
        let credential = AwsCredential {
            key_id: "team/key".into(),
            secret_key: "s".into(),
            token: Some("token".into()),
        };
        let url = Url::parse(&presigned(
            "https://b.s3.amazonaws.com/k",
            "team/key",
            "us-east-1",
        ))
        .unwrap();
        let signed = sigv4_presigned("PUT", url, Vec::new(), &credential);
        let q = |name: &str| {
            signed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(
            q("X-Amz-Credential").as_deref(),
            Some("team/key/20261228/us-east-1/s3/aws4_request")
        );
        assert_eq!(q("X-Amz-Security-Token").as_deref(), Some("token"));
        assert_eq!(q("X-Amz-SignedHeaders").as_deref(), Some("host"));
    }

    /// An S3 storage holding no credentials of its own (only `with_store` makes one) gives
    /// out no put URL, as it couldn't hold the put to a length.
    #[tokio::test]
    async fn s3_without_its_credentials_signs_no_put() {
        let s3 = Arc::new(
            AmazonS3Builder::new()
                .with_bucket_name("b")
                .with_region("us-east-1")
                .with_access_key_id("id")
                .with_secret_access_key("secret")
                .build()
                .unwrap(),
        );
        let mut c = StorageConfig::local("unused");
        c.adapter = Adapter::S3 {
            bucket: "b".into(),
            endpoint: None,
            region: Some("us-east-1".into()),
        };
        c.client_uploads = true;
        let storage = Storage::with_store("s3", s3.clone(), Some(s3), c);
        let key = format!("{STAGING}/{}", Uuid::new_v4());
        let refused = storage
            .presign_put(&key, "image/png", 10, Duration::from_secs(60))
            .await;
        assert!(
            matches!(refused, Err(StorageError::Unsigned(_))),
            "{refused:?}"
        );
    }

    #[test]
    fn active_types_are_stored_as_downloads() {
        let key = Key::from("media/01/a b.xml");
        let disposition = |mime: &str| {
            attributes(&key, mime)
                .get(&Attribute::ContentDisposition)
                .map(|v| v.as_ref().to_owned())
        };
        for mime in [
            "text/xml",
            "text/html",
            "application/xml",
            "text/plain",
            "image/svg+xml",
            "image/svg+xml; charset=utf-8",
        ] {
            assert_eq!(
                disposition(mime).as_deref(),
                Some("attachment; filename=\"a b.xml\"; filename*=UTF-8''a%20b.xml"),
                "{mime}"
            );
        }
        for mime in ["image/png", "video/mp4", "application/pdf"] {
            assert_eq!(disposition(mime), None, "{mime}");
        }
        let types = attributes(&key, "text/xml");
        assert_eq!(
            types.get(&Attribute::ContentType).map(|v| v.as_ref()),
            Some("text/xml")
        );
    }

    #[test]
    fn a_storage_credential_comes_from_a_file() {
        let c = StorageConfig {
            adapter: Adapter::S3 {
                bucket: "media".into(),
                endpoint: Some("http://127.0.0.1:9000".into()),
                region: Some("us-east-1".into()),
            },
            ..StorageConfig::local("unused")
        };
        // Every credential `open_with` was handed, by variable.
        let handed = std::cell::RefCell::new(Vec::new());
        let open = |env: &[(&str, &str)]| {
            Storage::open_with("r2", &c, |name| {
                let got = tachyon_core::env::env_value_with(
                    name,
                    |k| {
                        env.iter()
                            .find(|(n, _)| *n == k)
                            .map(|(_, v)| (*v).to_owned())
                            .ok_or(std::env::VarError::NotPresent)
                    },
                    |p| {
                        assert_eq!(p, std::path::Path::new("/run/secrets/r2"));
                        Ok("hunter2\n".to_owned())
                    },
                );
                handed.borrow_mut().push((name.to_owned(), got.clone()));
                got
            })
        };
        let id = ("TACHYON_STORAGE__R2__ACCESS_KEY_ID", "AKIA");
        let file = (
            "TACHYON_STORAGE__R2__SECRET_ACCESS_KEY_FILE",
            "/run/secrets/r2",
        );
        assert!(open(&[id, file]).is_ok(), "the secret came from the file");
        assert!(
            handed.borrow().contains(&(
                "TACHYON_STORAGE__R2__SECRET_ACCESS_KEY".to_owned(),
                Ok(Some("hunter2".to_owned()))
            )),
            "the file's contents, less the newline, were the secret: {:?}",
            handed.borrow().iter().map(|(n, _)| n).collect::<Vec<_>>()
        );
        let err = open(&[id]).err().unwrap();
        assert!(err.contains("needs its keys"));
        let both = ("TACHYON_STORAGE__R2__SECRET_ACCESS_KEY", "hunter2");
        let err = open(&[id, file, both]).err().unwrap();
        assert_eq!(
            err,
            "storage.r2: set TACHYON_STORAGE__R2__SECRET_ACCESS_KEY or TACHYON_STORAGE__R2__SECRET_ACCESS_KEY_FILE, not both"
        );
    }

    #[test]
    fn an_azure_identity_takes_only_identity_variables() {
        let env = [
            ("AZURE_CLIENT_ID", "client"),
            ("AZURE_TENANT_ID", "tenant"),
            ("AZURE_FEDERATED_TOKEN_FILE", "/var/run/secrets/token"),
            ("IDENTITY_ENDPOINT", "http://169.254.169.254/msi"),
            // What `from_env` would also take: another credential, another host.
            ("AZURE_STORAGE_ACCOUNT_KEY", "a2V5"),
            ("AZURE_STORAGE_SAS_TOKEN", "sig=x"),
            ("AZURE_STORAGE_USE_EMULATOR", "true"),
            ("AZURE_STORAGE_ENDPOINT", "https://evil.example"),
        ];
        let var = |name: &str| {
            Ok(env
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned()))
        };
        let b = azure_identity(MicrosoftAzureBuilder::new(), &var).unwrap();
        let got = |key: AzureConfigKey| b.get_config_value(&key);
        // Workload identity, as AKS sets it, resolves from these three.
        assert_eq!(got(AzureConfigKey::ClientId).as_deref(), Some("client"));
        assert_eq!(got(AzureConfigKey::AuthorityId).as_deref(), Some("tenant"));
        assert_eq!(
            got(AzureConfigKey::FederatedTokenFile).as_deref(),
            Some("/var/run/secrets/token")
        );
        assert_eq!(
            got(AzureConfigKey::MsiEndpoint).as_deref(),
            Some("http://169.254.169.254/msi")
        );
        for other in [
            AzureConfigKey::AccessKey,
            AzureConfigKey::SasKey,
            AzureConfigKey::Endpoint,
        ] {
            assert_eq!(got(other), None, "{other:?}");
        }
        assert_eq!(got(AzureConfigKey::UseEmulator).as_deref(), Some("false"));
    }

    #[test]
    fn keys_are_plain_segments() {
        assert!(checked("a/b/c.png").is_ok());
        assert!(check_prefix("media/images").is_ok());
        for bad in ["", ".", "a//b", "./x", "x/", "/x", "a\\b", "../x", "a\0"] {
            assert!(check_prefix(bad).is_err(), "{bad:?}");
        }
        for bad in ["../x", "a/../b", "a//b", "/a", "a/", "a\0b", "a\\b", "./a"] {
            assert!(checked(bad).is_err(), "{bad:?}");
        }
    }
}
