/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

use brokkr_models::models::stacks::NewStack;
use uuid::Uuid;

use crate::fixtures::TestFixture;
use brokkr_broker::dal::FilterType;

#[test]
fn test_create_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let new_stack = NewStack::new(
        "Test Stack".to_string(),
        Some("Test Description".to_string()),
        generator.id,
    )
    .expect("Failed to create NewStack");

    let created_stack = fixture
        .dal
        .stacks()
        .create(&new_stack)
        .expect("Failed to create stack");

    assert_eq!(created_stack.name, new_stack.name);
    assert_eq!(created_stack.description, new_stack.description);
}
#[test]
fn test_get_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let created_stack = fixture.create_test_stack("Test Stack".to_string(), None, generator.id);
    let search_stack_id = vec![created_stack.id];
    let retrieved_stack = fixture
        .dal
        .stacks()
        .get(search_stack_id)
        .expect("Failed to get stack");
    assert_eq!(retrieved_stack.len(), 1);
    assert_eq!(retrieved_stack[0].id, created_stack.id);
    assert_eq!(retrieved_stack[0].name, created_stack.name);
}

#[test]
fn test_get_deleted_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let created_stack = fixture.create_test_stack("Test Stack".to_string(), None, generator.id);

    fixture
        .dal
        .stacks()
        .soft_delete(created_stack.id)
        .expect("Failed to soft delete stack");

    let search_stack_id = vec![created_stack.id];
    let retrieved_stack = fixture
        .dal
        .stacks()
        .get(search_stack_id)
        .expect("Failed to get stack");
    assert_eq!(retrieved_stack.len(), 0);

    let retrieved_deleted_stack = fixture
        .dal
        .stacks()
        .get_including_deleted(created_stack.id)
        .expect("Failed to get deleted stack")
        .unwrap();
    assert_eq!(retrieved_deleted_stack.id, created_stack.id);
    assert!(retrieved_deleted_stack.deleted_at.is_some());
}

#[test]
fn test_list_stacks() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let deleted_stack = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);
    fixture
        .dal
        .stacks()
        .soft_delete(deleted_stack.id)
        .expect("Failed to soft delete stack");

    let active_stacks = fixture.dal.stacks().list().expect("Failed to list stacks");
    assert_eq!(active_stacks.len(), 1);
    assert_eq!(active_stacks[0].name, "Stack 1");

    let all_stacks = fixture
        .dal
        .stacks()
        .list_all()
        .expect("Failed to list all stacks");
    assert_eq!(all_stacks.len(), 2);
}

#[test]
fn test_update_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let mut stack = fixture.create_test_stack("Before".to_string(), None, generator.id);
    let other = fixture.create_test_stack("Other".to_string(), None, generator.id);

    stack.name = "After".to_string();
    stack.description = Some("New description".to_string());
    let returned = fixture
        .dal
        .stacks()
        .update(stack.id, &stack)
        .expect("Failed to update stack");
    assert_eq!(returned.name, "After");

    let stored = fixture
        .dal
        .stacks()
        .get(vec![stack.id])
        .expect("Failed to get stack");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "After");
    assert_eq!(stored[0].description.as_deref(), Some("New description"));

    // The update changes only the stack that it names.
    let untouched = fixture
        .dal
        .stacks()
        .get(vec![other.id])
        .expect("Failed to get stack");
    assert_eq!(untouched[0].name, "Other");
}

#[test]
fn test_soft_delete_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let created_stack = fixture.create_test_stack("To Be Deleted".to_string(), None, generator.id);

    let affected_rows = fixture
        .dal
        .stacks()
        .soft_delete(created_stack.id)
        .expect("Failed to soft delete stack");
    assert_eq!(affected_rows, 1);

    let deleted_stack = fixture
        .dal
        .stacks()
        .get_including_deleted(created_stack.id)
        .expect("Failed to get deleted stack")
        .unwrap();
    assert!(deleted_stack.deleted_at.is_some());
}

#[test]
fn test_hard_delete_stack() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let created_stack =
        fixture.create_test_stack("To Be Hard Deleted".to_string(), None, generator.id);

    // First, let's soft delete the stack
    fixture
        .dal
        .stacks()
        .soft_delete(created_stack.id)
        .expect("Failed to soft delete stack");

    // Verify the stack is still retrievable when including deleted items
    let soft_deleted_stack = fixture
        .dal
        .stacks()
        .get_including_deleted(created_stack.id)
        .expect("Failed to get soft-deleted stack")
        .expect("Soft-deleted stack not found");
    assert!(soft_deleted_stack.deleted_at.is_some());

    // Now, let's hard delete the stack
    let affected_rows = fixture
        .dal
        .stacks()
        .hard_delete(created_stack.id)
        .expect("Failed to hard delete stack");
    assert_eq!(affected_rows, 1);

    // Verify the stack is no longer retrievable, even when including deleted items
    let hard_deleted_stack = fixture
        .dal
        .stacks()
        .get_including_deleted(created_stack.id)
        .expect("Failed to attempt retrieval of hard-deleted stack");
    assert!(hard_deleted_stack.is_none());
}

#[test]
fn test_hard_delete_non_existent_stack() {
    let fixture = TestFixture::new();
    let non_existent_id = Uuid::new_v4();

    let affected_rows = fixture
        .dal
        .stacks()
        .hard_delete(non_existent_id)
        .expect("Hard delete operation failed");
    assert_eq!(
        affected_rows, 0,
        "No rows should be affected when hard deleting a non-existent stack"
    );
}

#[test]
fn test_filter_by_labels_or() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let stack2 = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);

    fixture.create_test_stack_label(stack1.id, "label1".to_string());
    fixture.create_test_stack_label(stack1.id, "label2".to_string());
    fixture.create_test_stack_label(stack2.id, "label2".to_string());

    let or_filtered = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label1".to_string(), "label2".to_string()],
            FilterType::Or,
        )
        .expect("Failed to filter stacks by labels (OR)");
    assert_eq!(or_filtered.len(), 2);
    assert!(or_filtered.iter().any(|s| s.id == stack1.id));
    assert!(or_filtered.iter().any(|s| s.id == stack2.id));
}

#[test]
fn test_filter_by_labels_and() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let stack2 = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);

    fixture.create_test_stack_label(stack1.id, "label1".to_string());
    fixture.create_test_stack_label(stack1.id, "label2".to_string());
    fixture.create_test_stack_label(stack2.id, "label2".to_string());

    let and_filtered = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label1".to_string(), "label2".to_string()],
            FilterType::And,
        )
        .expect("Failed to filter stacks by labels (AND)");
    assert_eq!(and_filtered.len(), 1);
    assert_eq!(and_filtered[0].id, stack1.id);
}

#[test]
fn test_filter_by_labels_no_match() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    fixture.create_test_stack_label(stack1.id, "label1".to_string());

    let and_filtered_no_match = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label1".to_string(), "label3".to_string()],
            FilterType::And,
        )
        .expect("Failed to filter stacks by non-matching labels (AND)");
    assert_eq!(and_filtered_no_match.len(), 0);
}

#[test]
fn test_filter_by_labels_empty_input() {
    let fixture = TestFixture::new();

    let empty_filter = fixture
        .dal
        .stacks()
        .filter_by_labels(vec![], FilterType::Or)
        .expect("Failed to filter stacks with empty label list");
    assert_eq!(empty_filter.len(), 0);
}

#[test]
fn test_filter_by_labels_non_existent() {
    let fixture = TestFixture::new();

    let non_matching = fixture
        .dal
        .stacks()
        .filter_by_labels(vec!["non_existent_label".to_string()], FilterType::Or)
        .expect("Failed to filter stacks with non-matching label");
    assert_eq!(non_matching.len(), 0);
}

#[test]
fn test_filter_by_labels_duplicate() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let stack2 = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);

    fixture.create_test_stack_label(stack1.id, "label2".to_string());
    fixture.create_test_stack_label(stack2.id, "label2".to_string());

    let filtered = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label2".to_string(), "label2".to_string()],
            FilterType::Or,
        )
        .expect("Failed to filter stacks by duplicate labels");
    assert_eq!(filtered.len(), 2);
    assert!(filtered.iter().any(|s| s.id == stack1.id));
    assert!(filtered.iter().any(|s| s.id == stack2.id));
}

#[test]
fn test_filter_by_labels_mixed_existing_and_non_existent() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    fixture.create_test_stack_label(stack1.id, "label1".to_string());

    let non_existent_label = "non_existent_label".to_string();

    let or_filtered = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label1".to_string(), non_existent_label.clone()],
            FilterType::Or,
        )
        .expect("Failed to filter stacks with mix of existing and non-existent labels (OR)");
    assert_eq!(
        or_filtered.len(),
        1,
        "OR filtering with mix of labels should return results for existing labels"
    );
    assert_eq!(or_filtered[0].id, stack1.id);

    let and_filtered = fixture
        .dal
        .stacks()
        .filter_by_labels(
            vec!["label1".to_string(), non_existent_label],
            FilterType::And,
        )
        .expect("Failed to filter stacks with mix of existing and non-existent labels (AND)");
    assert_eq!(
        and_filtered.len(),
        0,
        "AND filtering with mix of labels including non-existent should return empty result"
    );
}

#[test]
fn test_filter_by_annotations() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let stack2 = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);
    let stack3 = fixture.create_test_stack("Stack 3".to_string(), None, generator.id);

    fixture.create_test_stack_annotation(stack1.id, "key1", "value1");
    fixture.create_test_stack_annotation(stack1.id, "key2", "value2");
    fixture.create_test_stack_annotation(stack2.id, "key2", "value2");
    fixture.create_test_stack_annotation(stack3.id, "key3", "value3");

    // Test OR filter
    let or_filtered = fixture
        .dal
        .stacks()
        .filter_by_annotations(
            vec![
                ("key1".to_string(), "value1".to_string()),
                ("key2".to_string(), "value2".to_string()),
            ],
            FilterType::Or,
        )
        .expect("Failed to filter stacks by annotations (OR)");
    assert_eq!(or_filtered.len(), 2);
    assert!(or_filtered.iter().any(|s| s.id == stack1.id));
    assert!(or_filtered.iter().any(|s| s.id == stack2.id));

    // Test AND filter
    let and_filtered = fixture
        .dal
        .stacks()
        .filter_by_annotations(
            vec![
                ("key1".to_string(), "value1".to_string()),
                ("key2".to_string(), "value2".to_string()),
            ],
            FilterType::And,
        )
        .expect("Failed to filter stacks by annotations (AND)");
    assert_eq!(and_filtered.len(), 1);
    assert_eq!(and_filtered[0].id, stack1.id);

    // Test empty input
    let empty_filter = fixture
        .dal
        .stacks()
        .filter_by_annotations(vec![], FilterType::Or)
        .expect("Failed to filter stacks with empty annotation list");
    assert_eq!(empty_filter.len(), 0);

    // Test non-matching filter
    let non_matching = fixture
        .dal
        .stacks()
        .filter_by_annotations(
            vec![(
                "non_existent_key".to_string(),
                "non_existent_value".to_string(),
            )],
            FilterType::Or,
        )
        .expect("Failed to filter stacks with non-matching annotation");
    assert_eq!(non_matching.len(), 0);
}

#[test]
fn test_get_associated_stacks() {
    let fixture = TestFixture::new();

    // Try to list all stacks
    let _stacks = fixture.dal.stacks().list().expect("Failed to list stacks");

    // Create agents
    let agent1 = fixture.create_test_agent("Agent 1".to_string(), "Cluster 1".to_string());
    let agent2 = fixture.create_test_agent("Agent 2".to_string(), "Cluster 2".to_string());

    // Create stacks
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );
    let stack1 = fixture.create_test_stack("Stack 1".to_string(), None, generator.id);
    let stack2 = fixture.create_test_stack("Stack 2".to_string(), None, generator.id);
    let stack3 = fixture.create_test_stack("Stack 3".to_string(), None, generator.id);
    let stack4 = fixture.create_test_stack("Stack 4".to_string(), None, generator.id);

    // Registration is the consent boundary for label/annotation matching
    // (BROKKR-T-0287): agent1 must be registered with the stacks' generator for
    // its label and annotation matches to associate. agent2 stays unregistered.
    fixture.register_agent_with_generator(agent1.id, generator.id);

    // Add labels

    fixture.create_test_agent_label(agent1.id, "label1".to_string());
    fixture.create_test_agent_label(agent1.id, "label2".to_string());
    fixture.create_test_stack_label(stack1.id, "label1".to_string());
    fixture.create_test_stack_label(stack2.id, "label2".to_string());

    // Verify labels
    let _agent_labels = fixture
        .dal
        .agent_labels()
        .list_for_agent(agent1.id)
        .expect("Failed to list agent labels");

    let _stack1_labels = fixture
        .dal
        .stack_labels()
        .list_for_stack(stack1.id)
        .expect("Failed to list stack1 labels");

    let _stack2_labels = fixture
        .dal
        .stack_labels()
        .list_for_stack(stack2.id)
        .expect("Failed to list stack2 labels");

    // Add annotations
    fixture.create_test_agent_annotation(agent1.id, "key1".to_string(), "value1".to_string());
    fixture.create_test_agent_annotation(agent1.id, "key2".to_string(), "value2".to_string());
    fixture.create_test_stack_annotation(stack2.id, "key1", "value1");
    fixture.create_test_stack_annotation(stack3.id, "key2", "value2");

    // Add targets
    fixture.create_test_agent_target(agent1.id, stack3.id);
    fixture.create_test_agent_target(agent1.id, stack4.id);

    // Test get_associated_stacks
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent1.id)
        .unwrap();

    assert_eq!(associated_stacks.len(), 4);
    assert!(associated_stacks.iter().any(|s| s.id == stack1.id));
    assert!(associated_stacks.iter().any(|s| s.id == stack2.id));
    assert!(associated_stacks.iter().any(|s| s.id == stack3.id));
    assert!(associated_stacks.iter().any(|s| s.id == stack4.id));

    // Test with agent having no associations
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent2.id)
        .unwrap();
    assert!(associated_stacks.is_empty());

    // Test with non-existent agent
    let non_existent_uuid = Uuid::new_v4();
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(non_existent_uuid)
        .unwrap();
    assert!(associated_stacks.is_empty());

    // Test with deleted stack
    fixture.dal.stacks().soft_delete(stack1.id).unwrap();
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent1.id)
        .unwrap();
    assert_eq!(associated_stacks.len(), 3);
    assert!(!associated_stacks.iter().any(|s| s.id == stack1.id));

    // Test with only labels
    let agent3 = fixture.create_test_agent("Agent 3".to_string(), "Cluster 3".to_string());
    fixture.create_test_agent_label(agent3.id, "label1".to_string());
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent3.id)
        .unwrap();
    assert_eq!(associated_stacks.len(), 0); // stack1 is deleted

    // Test with only annotations (registered with the stacks' generator, so the
    // annotation match is within consent — BROKKR-T-0287)
    let agent4 = fixture.create_test_agent("Agent 4".to_string(), "Cluster 4".to_string());
    fixture.register_agent_with_generator(agent4.id, generator.id);
    fixture.create_test_agent_annotation(agent4.id, "key1".to_string(), "value1".to_string());
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent4.id)
        .unwrap();
    assert_eq!(associated_stacks.len(), 1);
    assert!(associated_stacks.iter().any(|s| s.id == stack2.id));

    // Test with only targets
    let agent5 = fixture.create_test_agent("Agent 5".to_string(), "Cluster 5".to_string());
    fixture.create_test_agent_target(agent5.id, stack4.id);
    let associated_stacks = fixture
        .dal
        .stacks()
        .get_associated_stacks(agent5.id)
        .unwrap();
    assert_eq!(associated_stacks.len(), 1);
    assert!(associated_stacks.iter().any(|s| s.id == stack4.id));
}

#[test]
fn test_recreate_stack_after_soft_delete() {
    let fixture = TestFixture::new();
    let generator = fixture.create_test_generator(
        "Test Generator".to_string(),
        None,
        "test_api_key_hash".to_string(),
    );

    // Create a stack with a specific name
    let original_stack =
        fixture.create_test_stack("Recreatable Stack".to_string(), None, generator.id);

    // Soft delete the stack
    fixture
        .dal
        .stacks()
        .soft_delete(original_stack.id)
        .expect("Failed to soft delete stack");

    // Verify the stack is soft-deleted
    let search_ids = vec![original_stack.id];
    let deleted = fixture
        .dal
        .stacks()
        .get(search_ids)
        .expect("Failed to check deleted stack");
    assert!(
        deleted.is_empty(),
        "Stack should not be visible after soft delete"
    );

    // Create a new stack with the SAME name
    // This should succeed because the partial unique index excludes soft-deleted records
    let new_stack = NewStack::new("Recreatable Stack".to_string(), None, generator.id)
        .expect("Failed to create NewStack");

    let recreated_stack = fixture
        .dal
        .stacks()
        .create(&new_stack)
        .expect("Should be able to recreate stack with same name after soft delete");

    // Verify the new stack was created with a different ID
    assert_ne!(recreated_stack.id, original_stack.id);
    assert_eq!(recreated_stack.name, "Recreatable Stack");

    // Both stacks should exist in the database (one active, one soft-deleted)
    let all_stacks = fixture
        .dal
        .stacks()
        .list_all()
        .expect("Failed to list all stacks");
    assert_eq!(all_stacks.len(), 2);
}

// ---------------------------------------------------------------------------
// BROKKR-T-0395: one rule for "the agent serves the stack".
// ---------------------------------------------------------------------------

/// The agents a stack push reaches: each agent that serves the stack by a
/// target, a label or an annotation, and no other.
#[test]
fn test_agents_serving_a_stack() {
    let fixture = TestFixture::new();
    let gen_id = fixture.admin_generator.id;
    let stack = fixture.create_test_stack("t0395-serving".to_string(), None, gen_id);
    fixture.create_test_stack_label(stack.id, "t0395-serving-team".to_string());
    fixture.create_test_stack_annotation(stack.id, "t0395-serving-tier", "gold");

    let by_target = fixture.create_test_agent("t0395-by-target".to_string(), "c".to_string());
    let by_label = fixture.create_test_agent("t0395-by-label".to_string(), "c".to_string());
    let by_annotation =
        fixture.create_test_agent("t0395-by-annotation".to_string(), "c".to_string());
    let by_all = fixture.create_test_agent("t0395-by-all".to_string(), "c".to_string());
    let unrelated = fixture.create_test_agent("t0395-unrelated".to_string(), "c".to_string());

    fixture.create_test_agent_target(by_target.id, stack.id);
    fixture.create_test_agent_label(by_label.id, "t0395-serving-team".to_string());
    fixture.create_test_agent_annotation(
        by_annotation.id,
        "t0395-serving-tier".to_string(),
        "gold".to_string(),
    );
    fixture.create_test_agent_target(by_all.id, stack.id);
    fixture.create_test_agent_label(by_all.id, "t0395-serving-team".to_string());
    fixture.create_test_agent_annotation(
        by_all.id,
        "t0395-serving-tier".to_string(),
        "gold".to_string(),
    );
    // A label of its own, and the right key with a different value: no match.
    fixture.create_test_agent_label(unrelated.id, "t0395-other-team".to_string());
    fixture.create_test_agent_annotation(
        unrelated.id,
        "t0395-serving-tier".to_string(),
        "silver".to_string(),
    );

    let mut expected = vec![by_target.id, by_label.id, by_annotation.id, by_all.id];
    expected.sort();
    let serving = fixture
        .dal
        .stacks()
        .agents_serving(stack.id)
        .expect("agents_serving failed");
    assert_eq!(serving, expected, "each serving agent once, and no other");

    for agent in [&by_target, &by_label, &by_annotation, &by_all] {
        assert!(
            fixture
                .dal
                .stacks()
                .agent_serves(agent.id, stack.id)
                .unwrap(),
            "{} serves the stack",
            agent.name
        );
    }
    assert!(
        !fixture
            .dal
            .stacks()
            .agent_serves(unrelated.id, stack.id)
            .unwrap()
    );

    // The per-agent list and the per-stack list are the same rule.
    for agent in [&by_target, &by_label, &by_annotation, &by_all, &unrelated] {
        let lists_stack = fixture
            .dal
            .stacks()
            .get_associated_stacks(agent.id)
            .unwrap()
            .iter()
            .any(|s| s.id == stack.id);
        assert_eq!(lists_stack, serving.contains(&agent.id), "{}", agent.name);
    }

    // A deleted stack has no serving agent.
    fixture.dal.stacks().soft_delete(stack.id).unwrap();
    assert!(
        fixture
            .dal
            .stacks()
            .agents_serving(stack.id)
            .unwrap()
            .is_empty()
    );
}

/// Registration is the consent boundary (BROKKR-T-0287): a shared label does
/// not make an agent serve a stack of a generator it is not registered with.
#[test]
fn test_agents_serving_needs_registration_for_a_label() {
    let fixture = TestFixture::new();
    let other = fixture.create_test_generator(
        "t0395-serving-other".to_string(),
        None,
        "t0395-serving-other-hash".to_string(),
    );
    let stack = fixture.create_test_stack("t0395-serving-noreg".to_string(), None, other.id);
    fixture.create_test_stack_label(stack.id, "t0395-noreg-team".to_string());
    let agent = fixture.create_test_agent("t0395-noreg".to_string(), "c".to_string());
    fixture.create_test_agent_label(agent.id, "t0395-noreg-team".to_string());

    assert!(
        fixture
            .dal
            .stacks()
            .agents_serving(stack.id)
            .unwrap()
            .is_empty()
    );

    fixture.register_agent_with_generator(agent.id, other.id);
    assert_eq!(
        fixture.dal.stacks().agents_serving(stack.id).unwrap(),
        vec![agent.id]
    );
}

#[test]
fn test_list_labeled_needs_each_label_and_keeps_the_generator() {
    // BROKKR-T-0426: the DAL of `GET /stacks?label=`.
    let fixture = TestFixture::new();
    let gen_a = fixture.create_test_generator("T0426 A".to_string(), None, "a".to_string());
    let gen_b = fixture.create_test_generator("T0426 B".to_string(), None, "b".to_string());
    let a_both = fixture.create_test_stack("a-both".to_string(), None, gen_a.id);
    fixture.create_test_stack_label(a_both.id, "run:x".to_string());
    fixture.create_test_stack_label(a_both.id, "env:ci".to_string());
    let a_one = fixture.create_test_stack("a-one".to_string(), None, gen_a.id);
    fixture.create_test_stack_label(a_one.id, "run:x".to_string());
    let b_both = fixture.create_test_stack("b-both".to_string(), None, gen_b.id);
    fixture.create_test_stack_label(b_both.id, "run:x".to_string());
    fixture.create_test_stack_label(b_both.id, "env:ci".to_string());

    let ids = |stacks: Vec<brokkr_models::models::stacks::Stack>| {
        let mut ids: Vec<Uuid> = stacks.into_iter().map(|s| s.id).collect();
        ids.sort();
        ids
    };
    let sorted = |mut v: Vec<Uuid>| {
        v.sort();
        v
    };
    let both = vec!["run:x".to_string(), "env:ci".to_string()];
    let dal = fixture.dal.stacks();

    assert_eq!(
        ids(dal.list_labeled(None, &both).unwrap()),
        sorted(vec![a_both.id, b_both.id])
    );
    assert_eq!(
        ids(dal.list_labeled(Some(gen_a.id), &both).unwrap()),
        vec![a_both.id]
    );
    assert_eq!(
        ids(dal
            .list_labeled(Some(gen_a.id), &["run:x".to_string()])
            .unwrap()),
        sorted(vec![a_both.id, a_one.id])
    );
    // No labels: the same rows as list_for_generator.
    assert_eq!(
        ids(dal.list_labeled(Some(gen_b.id), &[]).unwrap()),
        ids(dal.list_for_generator(gen_b.id).unwrap())
    );
    assert!(
        dal.list_labeled(None, &["run:none".to_string()])
            .unwrap()
            .is_empty()
    );
}
