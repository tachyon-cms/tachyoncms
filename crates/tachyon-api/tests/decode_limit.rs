//! `[uploads] decodes`, in a process of its own: the decode permits are per process, and
//! the first router built sizes them.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{ADMIN, PASSWORD, send, setup_json, signed_in, upload};
use serde_json::json;
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::fixtures;
use tachyon_media::storage::{StorageConfig, Storages};

/// With `decodes = 1`, uploads sent together decode one at a time.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_decode_runs_at_a_time_when_set_to_one(pool: PgPool) {
    let root = tempfile::tempdir().unwrap();
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(root.path()),
    )]))
    .unwrap();
    let options = Options {
        uploads: UploadsConfig {
            decodes: 1,
            job_decodes: 1,
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = setup_json(&pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let app = signed_in(app, ADMIN).await;
    let schema =
        json!({"slug": "images", "upload": true, "fields": [{"name": "alt", "type": "text"}]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    // Big enough that, with two permits, two decodes overlap.
    let big = image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
        8000,
        6000,
        image::Luma([90]),
    ));
    let png = fixtures::encoded(&big, image::ImageFormat::Png);
    drop(big);
    let uploads = (0..4).map(|i| {
        let (app, png) = (app.clone(), &png);
        async move {
            upload(
                &app,
                "POST",
                "/api/images",
                Some(png),
                &format!("{i}.png"),
                None,
            )
            .await
        }
    });
    for res in futures_util::future::join_all(uploads).await {
        assert_eq!(res.status, 201, "{}", res.json);
    }
    assert_eq!(tachyon_api::decodes_peak(), 1);
}
