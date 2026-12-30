/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

use crate::fixtures::TestFixture;
use brokkr_models::models::template_targets::{NewTemplateTarget, TemplateTarget};
use diesel::result::{DatabaseErrorKind, Error};
use uuid::Uuid;

fn template(fixture: &TestFixture, name: &str) -> Uuid {
    fixture
        .create_test_template(
            None,
            name.to_string(),
            None,
            "kind: ConfigMap".to_string(),
            "{}".to_string(),
        )
        .id
}

fn stack(fixture: &TestFixture, name: &str) -> Uuid {
    fixture
        .create_test_stack(name.to_string(), None, fixture.admin_generator.id)
        .id
}

fn target(fixture: &TestFixture, template_id: Uuid, stack_id: Uuid) -> TemplateTarget {
    fixture
        .dal
        .template_targets()
        .create(&NewTemplateTarget::new(template_id, stack_id).unwrap())
        .expect("Failed to create template target")
}

fn ids(targets: Vec<TemplateTarget>) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = targets.into_iter().map(|t| t.id).collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

#[test]
fn test_create_and_get_template_target() {
    let fixture = TestFixture::new();
    let template_id = template(&fixture, "template");
    let stack_id = stack(&fixture, "stack");

    let created = target(&fixture, template_id, stack_id);

    let stored = fixture
        .dal
        .template_targets()
        .get(created.id)
        .unwrap()
        .expect("the target must be stored");
    assert_eq!(stored.template_id, template_id);
    assert_eq!(stored.stack_id, stack_id);
    assert!(
        fixture
            .dal
            .template_targets()
            .get(Uuid::new_v4())
            .unwrap()
            .is_none()
    );
}

#[test]
fn test_template_target_pair_is_unique() {
    let fixture = TestFixture::new();
    let template_id = template(&fixture, "template");
    let stack_id = stack(&fixture, "stack");
    target(&fixture, template_id, stack_id);

    let second = fixture
        .dal
        .template_targets()
        .create(&NewTemplateTarget::new(template_id, stack_id).unwrap());

    assert!(matches!(
        second,
        Err(Error::DatabaseError(DatabaseErrorKind::UniqueViolation, _))
    ));
}

#[test]
fn test_list_and_exists_template_targets() {
    let fixture = TestFixture::new();
    let (template_a, template_b) = (template(&fixture, "a"), template(&fixture, "b"));
    let (stack_1, stack_2) = (stack(&fixture, "one"), stack(&fixture, "two"));
    let a1 = target(&fixture, template_a, stack_1).id;
    let a2 = target(&fixture, template_a, stack_2).id;
    let b1 = target(&fixture, template_b, stack_1).id;

    let targets = fixture.dal.template_targets();
    assert_eq!(ids(targets.list().unwrap()), sorted(vec![a1, a2, b1]));
    assert_eq!(
        ids(targets.list_for_template(template_a).unwrap()),
        sorted(vec![a1, a2])
    );
    assert_eq!(
        ids(targets.list_for_stack(stack_1).unwrap()),
        sorted(vec![a1, b1])
    );
    assert!(targets.exists(template_b, stack_1).unwrap());
    // Each of the two ids has a target, but not with the other.
    assert!(!targets.exists(template_b, stack_2).unwrap());
}

#[test]
fn test_delete_template_targets() {
    let fixture = TestFixture::new();
    let (template_a, template_b) = (template(&fixture, "a"), template(&fixture, "b"));
    let (stack_1, stack_2) = (stack(&fixture, "one"), stack(&fixture, "two"));
    let a1 = target(&fixture, template_a, stack_1).id;
    let a2 = target(&fixture, template_a, stack_2).id;
    let b1 = target(&fixture, template_b, stack_1).id;
    let b2 = target(&fixture, template_b, stack_2).id;

    let targets = fixture.dal.template_targets();
    assert_eq!(targets.delete(a1).unwrap(), 1);
    assert_eq!(ids(targets.list().unwrap()), sorted(vec![a2, b1, b2]));

    assert_eq!(targets.delete_for_template(template_b).unwrap(), 2);
    assert_eq!(ids(targets.list().unwrap()), vec![a2]);

    assert_eq!(targets.delete_for_stack(stack_1).unwrap(), 0);
    assert_eq!(targets.delete_for_stack(stack_2).unwrap(), 1);
    assert!(targets.list().unwrap().is_empty());
}
