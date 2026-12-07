use super::*;
use crate::local_db::catalog::{self, CategoryInput, ItemInput};

fn mem_db() -> Connection {
    let path = std::env::temp_dir().join(format!(
        "mario_sync_test_{}_{}.db",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let db = crate::local_db::open_at(&path).unwrap();
    db.conn.into_inner().unwrap()
}

fn pending(conn: &Connection) -> Vec<(String, String, String)> {
    let mut st = conn
        .prepare("SELECT entity, entity_id, operation FROM outbox WHERE status = 'pending' ORDER BY created_at, rowid")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn local_writes_are_queued_in_outbox() {
    let mut c = mem_db();
    let cat = catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("Juices".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let item = catalog::create_item(
        &mut c,
        "s1",
        ItemInput {
            category_id: Some(cat.id.clone()),
            name: Some("Mango".into()),
            price: Some(80.0),
            tax_percent: Some(5.0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(item.category_name, "Juices");
    catalog::update_item(
        &mut c,
        &item.id,
        ItemInput {
            is_favourite: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    catalog::delete_category(&mut c, &cat.id).unwrap();

    let ops: Vec<_> = pending(&c)
        .into_iter()
        .map(|(e, _, o)| format!("{e}:{o}"))
        .collect();
    assert_eq!(
        ops,
        [
            "category:upsert",
            "item:upsert",
            "item:upsert",
            "category:delete"
        ]
    );
    assert!(catalog::list_categories(&c, "s1").unwrap().is_empty()); // soft-deleted
}

#[test]
fn item_validation_matches_cloud_rules() {
    let mut c = mem_db();
    let bad_rate = ItemInput {
        name: Some("X".into()),
        tax_percent: Some(7.0),
        ..Default::default()
    };
    assert!(catalog::create_item(&mut c, "s1", bad_rate).is_err());
    let bad_hsn = ItemInput {
        name: Some("X".into()),
        hsn_code: Some("12a".into()),
        ..Default::default()
    };
    assert!(catalog::create_item(&mut c, "s1", bad_hsn).is_err());
    let other_store_cat = catalog::create_category(
        &mut c,
        "s2",
        CategoryInput {
            name: Some("Other".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let wrong_store = ItemInput {
        name: Some("X".into()),
        category_id: Some(other_store_cat.id),
        ..Default::default()
    };
    assert!(catalog::create_item(&mut c, "s1", wrong_store).is_err());
}

#[test]
fn pulled_events_apply_idempotently_and_skip_pending_records() {
    let mut c = mem_db();
    let local = catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("Local edit".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let events = vec![
        json!({"id": 1, "entity": "category", "op": "upsert", "entityId": "c-cloud",
               "payload": {"id": "c-cloud", "store_id": "s1", "name": "Cloud", "is_active": true,
                           "enabled": true, "is_favourite": false, "sort_order": 3}}),
        json!({"id": 2, "entity": "item", "op": "upsert", "entityId": "i-cloud",
               "payload": {"id": "i-cloud", "store_id": "s1", "category_id": "c-cloud", "name": "Lime",
                           "price": "45.50", "tax_percent": 5, "is_active": true, "enabled": false}}),
        // Conflicts with the pending local change -> acked but not applied.
        json!({"id": 3, "entity": "category", "op": "upsert", "entityId": local.id,
               "payload": {"id": local.id, "store_id": "s1", "name": "Cloud overwrite"}}),
        json!({"id": 4, "entity": "unknown_entity", "op": "upsert", "entityId": "x", "payload": {}}),
    ];
    // Applying twice (lost ack -> re-delivery) gives the same result.
    for _ in 0..2 {
        let (ids, changed) = apply_events(&mut c, &events).unwrap();
        assert_eq!(ids, vec![1, 2, 3, 4]);
        assert_eq!(changed, vec!["category".to_string(), "item".to_string()]);
    }

    let cats = catalog::list_categories(&c, "s1").unwrap();
    assert_eq!(cats.len(), 2);
    assert!(cats.iter().any(|x| x.name == "Local edit"));
    let items = catalog::list_items(&c, "s1").unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].price, 45.5);
    assert!(!items[0].enabled);
    assert_eq!(items[0].category_name, "Cloud");
    // Cloud events never create outbox entries.
    assert_eq!(pending(&c).len(), 1);

    apply_events(
        &mut c,
        &[json!({"id": 5, "entity": "item", "op": "delete", "entityId": "i-cloud", "payload": {}})],
    )
    .unwrap();
    assert!(catalog::list_items(&c, "s1").unwrap().is_empty());
}

#[test]
fn push_results_mark_outbox_once() {
    let mut c = mem_db();
    catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("A".into()),
            ..Default::default()
        },
    )
    .unwrap();
    catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("B".into()),
            ..Default::default()
        },
    )
    .unwrap();
    catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("C".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let batch = pending_batch(&mut c, "s1").unwrap();
    assert_eq!(batch.len(), 3);

    let results = vec![
        json!({"id": batch[0].0, "status": "applied"}),
        json!({"id": batch[1].0, "status": "duplicate"}),
        json!({"id": batch[2].0, "status": "rejected", "error": "bad"}),
    ];
    let out = record_push_results(&mut c, &results).unwrap();
    assert_eq!((out.acked, out.rejected), (2, 1));
    assert!(out.transient_error.is_none());
    assert!(pending_batch(&mut c, "s1").unwrap().is_empty());
    assert_eq!(outbox_counts(&c, "s1").unwrap(), (0, 1));
}

#[test]
fn transient_push_error_keeps_event_pending() {
    let mut c = mem_db();
    catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("A".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let batch = pending_batch(&mut c, "s1").unwrap();
    let out = record_push_results(
        &mut c,
        &[json!({"id": batch[0].0, "status": "error", "error": "db down"})],
    )
    .unwrap();
    assert_eq!(out.transient_error.as_deref(), Some("db down"));
    assert_eq!(pending_batch(&mut c, "s1").unwrap().len(), 1);
}

#[test]
fn snapshot_replaces_local_copy_but_keeps_pending_changes() {
    let mut c = mem_db();
    let mine = catalog::create_category(
        &mut c,
        "s1",
        CategoryInput {
            name: Some("Unsynced".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // A stale local row with no pending change (e.g. a rejected create).
    c.execute(
        "INSERT INTO categories (id, store_id, name, is_active) VALUES ('stale', 's1', 'Stale', 1)",
        [],
    )
    .unwrap();

    let cats = vec![
        json!({"id": "c1", "store_id": "s1", "name": "From cloud", "is_active": true, "sort_order": 1}),
    ];
    let items = vec![
        json!({"id": "i1", "store_id": "s1", "category_id": "c1", "name": "Tea", "price": 20, "is_active": false}),
    ];
    apply_snapshot(
        &mut c,
        "s1",
        &json!({ "categories": cats, "items": items }),
        "catalog_bootstrapped:s1",
    )
    .unwrap();

    let names: Vec<_> = catalog::list_categories(&c, "s1")
        .unwrap()
        .into_iter()
        .map(|x| x.name)
        .collect();
    assert!(names.contains(&"From cloud".to_string()));
    assert!(names.contains(&mine.name));
    assert!(!names.contains(&"Stale".to_string()));
    // Soft-deleted cloud items are stored but not listed.
    assert!(catalog::list_items(&c, "s1").unwrap().is_empty());
    let marked: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM app_meta WHERE key = 'catalog_bootstrapped:s1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 1);
}
