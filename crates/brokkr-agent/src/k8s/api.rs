/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! # Kubernetes API Module
//!
//! This module provides functionality for interacting with the Kubernetes API server.
//!
//! ## Key Components
//!
//! ### Client Creation
//! ```rust
//! pub async fn create_k8s_client(kubeconfig_path: Option<&str>) -> Result<K8sClient, Error>
//! ```
//! Creates a Kubernetes client using either in-cluster config or a provided kubeconfig path.
//!
//! ### Object Management
//! ```rust
//! pub async fn apply_k8s_objects(objects: &[DynamicObject], client: K8sClient) -> Result<(), Error>
//! ```
//! Applies Kubernetes objects to the cluster with proper ordering and validation.
//!
//! ## Error Handling
//!
//! The module implements comprehensive error handling for:
//! - API server connectivity issues
//! - Object validation failures
//! - Permission errors
//! - Resource conflicts
//!
//! ## Resource Ordering
//!
//! Objects are applied in the following order:
//! 1. Namespaces
//! 2. CustomResourceDefinitions
//! 3. Other resources

use crate::k8s::objects::verify_object_ownership;
use crate::k8s::objects::{BROKKR_AGENT_OWNER_ANNOTATION, CHECKSUM_ANNOTATION, STACK_LABEL};
use crate::metrics;
use backoff::ExponentialBackoffBuilder;
use k8s_openapi::api::core::v1::Namespace;
use kube::Api;
use kube::Client;
use kube::Client as K8sClient;
use kube::Discovery;
use kube::Error as KubeError;
use kube::ResourceExt;
use kube::api::DeleteParams;
use kube::api::DynamicObject;
use kube::api::GroupVersionKind;
use kube::api::Patch;
use kube::api::PatchParams;
use kube::core::TypeMeta;
use kube::discovery::ApiCapabilities;
use kube::discovery::ApiResource;
use kube::discovery::Scope;
use std::collections::BTreeMap;
use std::time::Duration;
use std::time::Instant;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

/// Retry configuration for Kubernetes operations
struct RetryConfig {
    max_elapsed_time: Duration,
    initial_interval: Duration,
    max_interval: Duration,
    multiplier: f64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_elapsed_time: Duration::from_secs(300), // 5 minutes
            initial_interval: Duration::from_secs(1),
            max_interval: Duration::from_secs(60),
            multiplier: 2.0,
        }
    }
}

/// Determines if a Kubernetes error is retryable
fn is_retryable_error(error: &KubeError) -> bool {
    match error {
        KubeError::Api(api_err) => {
            matches!(api_err.code, 429 | 500 | 503 | 504)
                || matches!(
                    api_err.reason.as_str(),
                    "ServiceUnavailable" | "InternalError" | "Timeout"
                )
        }
        _ => false,
    }
}

/// Executes a Kubernetes operation with retries
async fn with_retries<F, Fut, T>(
    operation: F,
    config: RetryConfig,
) -> Result<T, Box<dyn std::error::Error>>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, KubeError>>,
{
    let backoff = ExponentialBackoffBuilder::new()
        .with_initial_interval(config.initial_interval)
        .with_max_interval(config.max_interval)
        .with_multiplier(config.multiplier)
        .with_max_elapsed_time(Some(config.max_elapsed_time))
        .build();

    let operation_with_backoff = || async {
        match operation().await {
            Ok(value) => Ok(value),
            Err(error) => {
                if is_retryable_error(&error) {
                    warn!("Retryable error encountered: {}", error);
                    Err(backoff::Error::Transient {
                        err: error,
                        retry_after: None,
                    })
                } else {
                    error!("Non-retryable error encountered: {}", error);
                    Err(backoff::Error::Permanent(error))
                }
            }
        }
    };

    backoff::future::retry(backoff, operation_with_backoff)
        .await
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)
}

/// Applies a list of Kubernetes objects to the cluster using server-side apply.
///
/// # Arguments
/// * `k8s_objects` - List of DynamicObjects to apply
/// * `discovery` - Kubernetes Discovery client for API resource resolution
/// * `k8s_client` - Kubernetes client for API interactions
/// * `patch_params` - Parameters for the patch operation
///
/// # Returns
/// * `Result<(), Box<dyn std::error::Error>>` - Success or error with message
pub async fn apply_k8s_objects(
    k8s_objects: &[DynamicObject],
    k8s_client: K8sClient,
    patch_params: PatchParams,
) -> Result<(), Box<dyn std::error::Error>> {
    info!("Applying {} Kubernetes objects", k8s_objects.len());
    let start = Instant::now();

    let discovery = Discovery::new(k8s_client.clone())
        .run()
        .await
        .map_err(|e| {
            error!("Failed to create Kubernetes discovery client: {}", e);
            metrics::kubernetes_operations_total()
                .with_label_values(&["apply"])
                .inc();
            metrics::kubernetes_operation_duration_seconds()
                .with_label_values(&["apply"])
                .observe(start.elapsed().as_secs_f64());
            e
        })?;

    for k8s_object in k8s_objects {
        let default_namespace = &"default".to_string();
        let namespace = k8s_object
            .metadata
            .namespace
            .as_deref()
            .unwrap_or(default_namespace);

        let gvk = if let Some(tm) = &k8s_object.types {
            GroupVersionKind::try_from(tm)?
        } else {
            error!(
                "Cannot apply object without valid TypeMeta for object named '{}'",
                k8s_object.name_any()
            );
            return Err(format!(
                "Cannot apply object without valid TypeMeta for object named '{}'",
                k8s_object.name_any()
            )
            .into());
        };

        if let Some((ar, caps)) = discovery.resolve_gvk(&gvk) {
            let api = dynamic_api(ar, caps, k8s_client.clone(), Some(namespace), false);
            info!(
                "Applying {} '{}' in namespace '{}'",
                gvk.kind,
                k8s_object.name_any(),
                namespace
            );
            debug!("Object content:\n{}", serde_yaml::to_string(&k8s_object)?);

            let data = serde_json::to_value(k8s_object)?;
            let name = k8s_object.name_any();
            let name_for_error = name.clone();
            let patch_params = patch_params.clone();

            with_retries(
                move || {
                    let api = api.clone();
                    let name = name.clone();
                    let data = data.clone();
                    let patch_params = patch_params.clone();
                    async move { api.patch(&name, &patch_params, &Patch::Apply(data)).await }
                },
                RetryConfig::default(),
            )
            .await
            .map_err(|e| {
                error!(
                    "Failed to apply {} '{}' in namespace '{}': {}",
                    gvk.kind, name_for_error, namespace, e
                );
                e
            })?;

            info!(
                "Successfully applied {} '{}' in namespace '{}'",
                gvk.kind, name_for_error, namespace
            );
        } else {
            error!(
                "Failed to resolve GroupVersionKind for {} '{}' in namespace '{}'",
                gvk.kind,
                k8s_object.name_any(),
                namespace
            );
            return Err(format!(
                "Failed to resolve GroupVersionKind for {} '{}' in namespace '{}'",
                gvk.kind,
                k8s_object.name_any(),
                namespace
            )
            .into());
        }
    }

    info!(
        "Successfully applied all {} Kubernetes objects",
        k8s_objects.len()
    );

    // Record metrics for successful apply
    metrics::kubernetes_operations_total()
        .with_label_values(&["apply"])
        .inc();
    metrics::kubernetes_operation_duration_seconds()
        .with_label_values(&["apply"])
        .observe(start.elapsed().as_secs_f64());

    Ok(())
}

/// Creates a dynamic Kubernetes API client for a specific resource type
///
/// # Arguments
/// * `ar` - ApiResource describing the Kubernetes resource type
/// * `caps` - Capabilities of the API (e.g., list, watch, etc.)
/// * `client` - Kubernetes client instance
/// * `namespace` - Optional namespace to scope the API to
/// * `all_namespaces` - Whether to operate across all namespaces
///
/// # Returns
/// An `Api<DynamicObject>` instance configured for the specified resource type
pub fn dynamic_api(
    ar: ApiResource,
    caps: ApiCapabilities,
    client: K8sClient,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Api<DynamicObject> {
    if caps.scope == Scope::Cluster || all_namespaces {
        Api::all_with(client, &ar)
    } else if let Some(namespace) = namespace {
        Api::namespaced_with(client, namespace, &ar)
    } else {
        Api::default_namespaced_with(client, &ar)
    }
}

/// Retrieves all Kubernetes objects with a specific annotation key-value pair.
///
/// # Arguments
/// * `k8s_client` - Kubernetes client
/// * `discovery` - Kubernetes Discovery client
/// * `annotation_key` - Annotation key to filter by
/// * `annotation_value` - Annotation value to filter by
///
/// # Returns
/// * `Result<Vec<DynamicObject>, Box<dyn std::error::Error>>` - List of matching objects or error
pub async fn get_all_objects_by_annotation(
    k8s_client: &K8sClient,
    annotation_key: &str,
    annotation_value: &str,
    watch_namespace: Option<&str>,
) -> Result<Vec<DynamicObject>, Box<dyn std::error::Error>> {
    get_all_objects_matching(k8s_client, watch_namespace, |obj| {
        obj.metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(annotation_key))
            .is_some_and(|value| value == annotation_value)
    })
    .await
}

/// The ids of the stacks that this agent applied and that still have objects
/// on the cluster: each object with `brokkr.io/owner-id` = `agent_id` and a
/// `k8s.brokkr.io/stack` annotation. The scan is the same as
/// [`get_all_objects_by_annotation`]: all namespaces, or `watch_namespace` and
/// the cluster-scoped kinds. Gap detection seeds its set with this after a
/// restart (BROKKR-T-0431).
pub async fn managed_stack_ids(
    k8s_client: &K8sClient,
    agent_id: &Uuid,
    watch_namespace: Option<&str>,
) -> Result<std::collections::HashSet<Uuid>, Box<dyn std::error::Error>> {
    let objects = get_all_objects_matching(k8s_client, watch_namespace, |obj| {
        verify_object_ownership(obj, agent_id)
    })
    .await?;
    Ok(crate::managed_stacks::owned_stack_ids(&objects, agent_id))
}

/// Lists each kind the agent can list and keeps the objects that `keep`
/// accepts. A kind that fails to list is logged and skipped; when each kind
/// fails, the result is an error.
async fn get_all_objects_matching(
    k8s_client: &K8sClient,
    watch_namespace: Option<&str>,
    keep: impl Fn(&DynamicObject) -> bool,
) -> Result<Vec<DynamicObject>, Box<dyn std::error::Error>> {
    let mut results = Vec::new();

    let discovery = Discovery::new(k8s_client.clone())
        .run()
        .await
        .map_err(|e| {
            error!("Failed to create Kubernetes discovery client: {}", e);
            e
        })?;

    // When the agent is scoped to a single namespace (namespace-scoped RBAC),
    // list namespaced resources only in that namespace; cluster-scoped
    // resources still list cluster-wide (dynamic_api ignores the namespace for
    // Scope::Cluster). Listing all namespaces under namespace-scoped RBAC would
    // 403 on every call, and the prune step would then silently delete nothing.
    let (list_ns, all_ns) = match watch_namespace {
        Some(ns) => (Some(ns), false),
        None => (None, true),
    };

    let mut attempted = 0usize;
    let mut failed = 0usize;

    // Search through all API groups and resources
    for group in discovery.groups() {
        for (ar, caps) in group.recommended_resources() {
            let api: Api<DynamicObject> = dynamic_api(
                ar.clone(),
                caps.clone(),
                k8s_client.clone(),
                list_ns,
                all_ns,
            );

            attempted += 1;
            match api.list(&Default::default()).await {
                Ok(list) => {
                    let matching_objects =
                        list.items
                            .into_iter()
                            .filter(|obj| keep(obj))
                            .map(|mut obj| {
                                // Set TypeMeta directly
                                obj.types = Some(TypeMeta {
                                    api_version: if ar.group.is_empty() {
                                        ar.version.clone()
                                    } else {
                                        format!("{}/{}", ar.group, ar.version)
                                    },
                                    kind: ar.kind.clone(),
                                });
                                obj
                            });
                    results.extend(matching_objects);
                }
                Err(e) => {
                    failed += 1;
                    warn!("Error listing resources for {:?}: {:?}", ar, e);
                }
            }
        }
    }

    // If every single list failed, the agent almost certainly lacks the RBAC to
    // see its own objects. Surface that instead of returning an empty set that
    // would make the caller's prune a silent no-op.
    if attempted > 0 && failed == attempted {
        return Err(format!(
            "every resource listing failed ({failed}/{attempted}); check agent RBAC for namespace {watch_namespace:?}"
        )
        .into());
    }

    Ok(results)
}

/// Deletes a list of Kubernetes objects from the cluster.
///
/// # Arguments
/// * `k8s_objects` - List of DynamicObjects to delete
/// * `discovery` - Kubernetes Discovery client for API resource resolution
/// * `k8s_client` - Kubernetes client for API interactions
///
/// # Returns
/// * `Result<(), Box<dyn std::error::Error>>` - Success or error with message
pub async fn delete_k8s_objects(
    k8s_objects: &[DynamicObject],
    k8s_client: K8sClient,
    agent_id: &Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    info!(
        "Starting deletion of {} Kubernetes objects",
        k8s_objects.len()
    );
    let discovery = Discovery::new(k8s_client.clone())
        .run()
        .await
        .map_err(|e| {
            error!("Failed to create Kubernetes discovery client: {}", e);
            e
        })?;

    for k8s_object in k8s_objects {
        // Verify ownership before attempting deletion
        if !verify_object_ownership(k8s_object, agent_id) {
            error!(
                "Cannot delete object '{}' (kind: {}) as it is not owned by agent {}",
                k8s_object.name_any(),
                k8s_object.types.as_ref().map_or("unknown", |t| &t.kind),
                agent_id
            );
            return Err(format!(
                "Cannot delete object '{}' as it is not owned by this agent",
                k8s_object.name_any()
            )
            .into());
        }

        debug!("Processing k8s object for deletion: {:?}", k8s_object);
        let default_namespace = &"default".to_string();
        let namespace = k8s_object
            .metadata
            .namespace
            .as_ref()
            .unwrap_or(default_namespace);

        let gvk = if let Some(tm) = &k8s_object.types {
            GroupVersionKind::try_from(tm)?
        } else {
            error!(
                "Cannot delete object '{}' without valid TypeMeta",
                k8s_object.name_any()
            );
            return Err(format!(
                "Cannot delete object without valid TypeMeta {:?}",
                k8s_object
            )
            .into());
        };

        if let Some((ar, caps)) = discovery.resolve_gvk(&gvk) {
            let api = dynamic_api(ar, caps, k8s_client.clone(), Some(namespace), false);
            let name = k8s_object.name_any();
            let name_for_error = name.clone();
            info!(
                "Deleting {} '{}' in namespace '{}'",
                gvk.kind, name, namespace
            );

            with_retries(
                move || {
                    let api = api.clone();
                    let name = name.clone();
                    async move { api.delete(&name, &Default::default()).await }
                },
                RetryConfig::default(),
            )
            .await
            .map_err(|e| {
                error!(
                    "Failed to delete {} '{}' in namespace '{}': {}",
                    gvk.kind, name_for_error, namespace, e
                );
                e
            })?;

            info!(
                "Successfully deleted {} '{}' in namespace '{}'",
                gvk.kind, name_for_error, namespace
            );
        }
    }

    info!(
        "Successfully deleted all {} Kubernetes objects",
        k8s_objects.len()
    );
    Ok(())
}

/// Deletes all Kubernetes resources belonging to a stack that are owned by
/// this agent. Called when gap detection in the control loop finds a stack
/// that was in the previous reconcile cycle but is absent from the current
/// one — i.e., the agent's target for that stack was removed (e.g. via
/// generator deregistration). No broker call is made; this is agent-local.
pub async fn delete_stack_resources(
    stack_id: &str,
    client: K8sClient,
    agent_id: &Uuid,
    watch_namespace: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let objects =
        get_all_objects_by_annotation(&client, STACK_LABEL, stack_id, watch_namespace).await?;
    let owned: Vec<_> = objects
        .into_iter()
        .filter(|o| verify_object_ownership(o, agent_id))
        .collect();
    if owned.is_empty() {
        info!(%stack_id, "no owned resources to clean up for removed stack");
        return Ok(());
    }
    info!(%stack_id, count = owned.len(), "cleaning up owned resources for removed stack");
    delete_k8s_objects(&owned, client, agent_id).await
}

/// Validates Kubernetes objects against the API server without applying them.
///
/// # Arguments
/// * `k8s_objects` - List of DynamicObjects to validate
/// * `k8s_client` - Kubernetes client for API interactions
///
/// # Returns
/// * `Result<(), Box<dyn std::error::Error>>` - Success or error with validation message
pub async fn validate_k8s_objects(
    k8s_objects: &[DynamicObject],
    k8s_client: K8sClient,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut validation_errors = Vec::new();

    let discovery = Discovery::new(k8s_client.clone())
        .run()
        .await
        .map_err(|e| {
            error!("Failed to create Kubernetes discovery client: {}", e);
            e
        })?;

    for k8s_object in k8s_objects {
        let default_namespace = &"default".to_string();
        let namespace = k8s_object
            .metadata
            .namespace
            .as_deref()
            .unwrap_or(default_namespace);

        let gvk = if let Some(tm) = &k8s_object.types {
            match GroupVersionKind::try_from(tm) {
                Ok(gvk) => gvk,
                Err(e) => {
                    validation_errors.push(format!(
                        "Invalid TypeMeta for object '{}': {}",
                        k8s_object.name_any(),
                        e
                    ));
                    continue;
                }
            }
        } else {
            validation_errors.push(format!(
                "Missing TypeMeta for object '{}'",
                k8s_object.name_any()
            ));
            continue;
        };

        if let Some((ar, caps)) = discovery.resolve_gvk(&gvk) {
            let api = dynamic_api(ar, caps, k8s_client.clone(), Some(namespace), false);

            match serde_json::to_value(k8s_object) {
                Ok(data) => {
                    let mut patch_params = PatchParams::apply("validation");
                    patch_params = patch_params.dry_run();
                    patch_params.force = true;

                    match api
                        .patch(&k8s_object.name_any(), &patch_params, &Patch::Apply(data))
                        .await
                    {
                        Ok(_) => {
                            info!(
                                "Validation successful for {:?} '{}'",
                                gvk.kind,
                                k8s_object.name_any()
                            );
                        }
                        Err(e) => {
                            error!(
                                "Validation failed for {:?} '{}': {:?}",
                                gvk.kind,
                                k8s_object.name_any(),
                                e
                            );
                            validation_errors.push(format!(
                                "Validation failed for {} '{}': {}",
                                gvk.kind,
                                k8s_object.name_any(),
                                e
                            ));
                        }
                    }
                }
                Err(e) => {
                    validation_errors.push(format!(
                        "Failed to serialize object '{}': {}",
                        k8s_object.name_any(),
                        e
                    ));
                }
            }
        } else {
            validation_errors.push(format!(
                "Unable to resolve GVK {:?} for object '{}'",
                gvk,
                k8s_object.name_any()
            ));
        }
    }

    if validation_errors.is_empty() {
        Ok(())
    } else {
        Err(validation_errors.join("\n").into())
    }
}

/// Applies a single Kubernetes object with proper annotations.
///
/// # Arguments
/// * `object` - The DynamicObject to apply
/// * `client` - Kubernetes client
/// * `stack_id` - Stack ID for annotation
/// * `checksum` - Checksum for annotation
async fn apply_single_object(
    object: &DynamicObject,
    client: &Client,
    stack_id: &str,
    checksum: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let kind = object
        .types
        .as_ref()
        .map(|t| t.kind.clone())
        .unwrap_or_default();
    let namespace = object
        .metadata
        .namespace
        .as_deref()
        .unwrap_or("default")
        .to_string();
    let name = object.metadata.name.as_deref().unwrap_or("").to_string();
    let key = format!("{}:{}@{}", kind, name, namespace);

    debug!(
        "Applying priority object: kind={}, namespace={}, name={}",
        kind, namespace, name
    );

    // Prepare object with annotations
    let mut object = object.clone();
    let annotations = object
        .metadata
        .annotations
        .get_or_insert_with(BTreeMap::new);
    annotations.insert(STACK_LABEL.to_string(), stack_id.to_string());
    annotations.insert(CHECKSUM_ANNOTATION.to_string(), checksum.to_string());

    let mut params = PatchParams::apply("brokkr-controller");
    params.force = true;

    if let Some(gvk) = object.types.as_ref() {
        let gvk = GroupVersionKind::try_from(gvk)?;
        match Discovery::new(client.clone())
            .run()
            .await?
            .resolve_gvk(&gvk)
        {
            Some((ar, caps)) => {
                let api = dynamic_api(ar, caps, client.clone(), Some(&namespace), false);

                let patch = Patch::Apply(&object);
                match api.patch(&name, &params, &patch).await {
                    Ok(_) => {
                        debug!("Successfully applied priority object {}", key);
                        Ok(())
                    }
                    Err(e) => {
                        error!("Failed to apply priority object {}: {}", key, e);
                        Err(Box::new(e))
                    }
                }
            }
            _ => Err(format!("Failed to resolve GVK for {}", key).into()),
        }
    } else {
        Err(format!("Missing TypeMeta for {}", key).into())
    }
}

/// Rolls back namespaces that were created during a failed reconciliation.
///
/// # Arguments
/// * `client` - Kubernetes client
/// * `namespaces` - List of namespace names to delete
async fn rollback_namespaces(client: &Client, namespaces: &[String]) {
    if namespaces.is_empty() {
        return;
    }

    warn!(
        "Rolling back {} namespace(s) due to reconciliation failure",
        namespaces.len()
    );

    for ns_name in namespaces {
        info!("Deleting namespace '{}' as part of rollback", ns_name);

        // Create a namespace API
        let ns_api: Api<Namespace> = Api::all(client.clone());

        match ns_api.delete(ns_name, &DeleteParams::default()).await {
            Ok(_) => {
                info!(
                    "Successfully deleted namespace '{}' during rollback",
                    ns_name
                );
            }
            Err(e) => {
                // Log but don't fail - best effort cleanup
                warn!(
                    "Failed to delete namespace '{}' during rollback: {}",
                    ns_name, e
                );
            }
        }
    }
}

/// Resolves a `GroupVersionKind` against a lazily-built, reused `Discovery`
/// snapshot, refreshing it once on a miss.
///
/// `reconcile_target_state` previously rebuilt `Discovery::new(client).run()`
/// for every object in both the apply and prune loops — a full discovery sweep
/// (dozens of API calls) per object. This builds the snapshot once and reuses
/// it across the whole reconcile. The single refresh-on-miss preserves
/// T-0203's fail-closed correctness: a CRD applied as a priority object earlier
/// in the *same* reconcile may not have been served yet when the snapshot was
/// first built, so a miss re-runs discovery before the caller concludes the GVK
/// is unresolvable.
async fn resolve_gvk_cached(
    discovery: &mut Option<Discovery>,
    client: &Client,
    gvk: &GroupVersionKind,
) -> Result<Option<(ApiResource, ApiCapabilities)>, kube::Error> {
    if let Some(d) = discovery.as_ref()
        && let Some(hit) = d.resolve_gvk(gvk)
    {
        return Ok(Some(hit));
    }
    // No snapshot yet, or a miss: (re)build discovery once and retry.
    let fresh = Discovery::new(client.clone()).run().await?;
    let resolved = fresh.resolve_gvk(gvk);
    *discovery = Some(fresh);
    Ok(resolved)
}

/// Reconciles the target state of Kubernetes objects for a stack.
///
/// This function:
/// 1. Applies priority resources (Namespaces, CRDs) first to ensure dependencies exist
/// 2. Validates remaining objects against the API server
/// 3. Applies all resources with server-side apply
/// 4. Prunes any objects that are no longer part of the desired state but belong to the same stack
/// 5. Rolls back namespace creation if any part of the reconciliation fails
///
/// # Arguments
/// * `k8s_objects` - List of DynamicObjects representing the desired state
/// * `k8s_client` - Kubernetes client for API interactions
///
/// # Returns
/// * `Result<(), Box<dyn std::error::Error>>` - Success or error with message
pub async fn reconcile_target_state(
    objects: &[DynamicObject],
    client: Client,
    stack_id: &str,
    checksum: &str,
    agent_id: &Uuid,
    watch_namespace: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    info!(
        "Starting reconciliation with stack_id={}, checksum={}",
        stack_id, checksum
    );

    // One API-discovery snapshot reused across the apply and prune loops
    // (built lazily on first resolve, after any priority CRDs are applied),
    // instead of a fresh Discovery::new().run() per object.
    let mut discovery: Option<Discovery> = None;

    // If we have objects to apply, handle them in dependency order
    if !objects.is_empty() {
        // Separate priority objects (Namespaces, CRDs) from regular objects
        // Priority objects must be applied first before we can validate namespaced resources
        let (priority_objects, regular_objects): (Vec<_>, Vec<_>) =
            objects.iter().partition(|obj| {
                obj.types
                    .as_ref()
                    .map(|t| t.kind == "Namespace" || t.kind == "CustomResourceDefinition")
                    .unwrap_or(false)
            });

        // Track namespaces we create so we can roll them back on failure
        let mut created_namespaces: Vec<String> = Vec::new();

        // Apply priority objects (Namespaces, CRDs) first without validation
        // These are cluster-scoped and don't have namespace dependencies
        if !priority_objects.is_empty() {
            info!(
                "Applying {} priority resources (Namespaces/CRDs) first",
                priority_objects.len()
            );
            for object in &priority_objects {
                // Track namespace names for potential rollback — but only
                // namespaces that do NOT already exist. Rolling back a
                // pre-existing namespace would delete everything inside it
                // (BROKKR-T-0193).
                if object
                    .types
                    .as_ref()
                    .map(|t| t.kind == "Namespace")
                    .unwrap_or(false)
                    && let Some(name) = &object.metadata.name
                {
                    let ns_api: Api<Namespace> = Api::all(client.clone());
                    match ns_api.get_opt(name).await {
                        Ok(None) => created_namespaces.push(name.clone()),
                        Ok(Some(_)) => {
                            debug!(
                                "Namespace '{}' already exists; excluded from rollback",
                                name
                            );
                        }
                        Err(e) => {
                            // If we can't tell, err on the side of NOT
                            // deleting it during rollback.
                            warn!(
                                "Could not check existence of namespace '{}' ({}); excluding from rollback",
                                name, e
                            );
                        }
                    }
                }

                if let Err(e) = apply_single_object(object, &client, stack_id, checksum).await {
                    // Rollback: delete any namespaces we created
                    rollback_namespaces(&client, &created_namespaces).await;
                    return Err(e);
                }
            }
        }

        // Now validate remaining objects (namespaces exist at this point)
        if !regular_objects.is_empty() {
            debug!("Validating {} regular objects", regular_objects.len());
            let regular_refs: Vec<DynamicObject> =
                regular_objects.iter().map(|o| (*o).clone()).collect();
            if let Err(e) = validate_k8s_objects(&regular_refs, client.clone()).await {
                error!("Validation failed: {}", e);
                // Rollback: delete any namespaces we created
                rollback_namespaces(&client, &created_namespaces).await;
                return Err(e);
            }
            debug!("All objects validated successfully");
        }

        // Apply all resources with server-side apply
        // (Priority objects were already applied, but applying again is idempotent)
        info!("Applying {} resources", objects.len());
        for object in objects {
            let kind = object
                .types
                .as_ref()
                .map(|t| t.kind.clone())
                .unwrap_or_default();
            // A manifest without an explicit namespace lands in the agent's
            // watch_namespace when it is scoped to one, falling back to
            // "default" only for a cluster-wide agent.
            let namespace = object
                .metadata
                .namespace
                .as_deref()
                .or(watch_namespace)
                .unwrap_or("default")
                .to_string();
            let name = object.metadata.name.as_deref().unwrap_or("").to_string();
            let key = format!("{}:{}@{}", kind, name, namespace);

            debug!(
                "Processing object: kind={}, namespace={}, name={}",
                kind, namespace, name
            );

            // Prepare object with annotations
            let mut object = object.clone();
            let annotations = object
                .metadata
                .annotations
                .get_or_insert_with(BTreeMap::new);
            annotations.insert(STACK_LABEL.to_string(), stack_id.to_string());
            annotations.insert(CHECKSUM_ANNOTATION.to_string(), checksum.to_string());
            // Stamp ownership so the prune step can tell this agent's objects
            // apart from another agent's (or a user's) that merely carry the
            // same stack annotation. In production create_k8s_objects already
            // sets this; stamping here keeps reconcile correct regardless of
            // how the objects were built.
            annotations.insert(
                BROKKR_AGENT_OWNER_ANNOTATION.to_string(),
                agent_id.to_string(),
            );

            let mut params = PatchParams::apply("brokkr-controller");
            params.force = true;

            // Fail closed: an object with no TypeMeta, or one whose API resource
            // can't be resolved (e.g. a CRD that hasn't established yet, or a
            // discovery race), must abort the reconcile BEFORE the prune step.
            // Silently skipping it here would leave the new copy unapplied and
            // then let prune delete the old copy on checksum mismatch — a
            // delete-without-replace.
            let gvk_meta = match object.types.as_ref() {
                Some(t) => t,
                None => {
                    error!(
                        "Object {} has no TypeMeta; aborting reconcile before prune",
                        key
                    );
                    rollback_namespaces(&client, &created_namespaces).await;
                    return Err(format!("object {} has no TypeMeta", key).into());
                }
            };
            let gvk = GroupVersionKind::try_from(gvk_meta)?;
            let Some((ar, caps)) = resolve_gvk_cached(&mut discovery, &client, &gvk).await? else {
                error!(
                    "Could not resolve API resource for {} ({:?}); aborting reconcile before prune",
                    key, gvk
                );
                rollback_namespaces(&client, &created_namespaces).await;
                return Err(format!("could not resolve API resource for {}", key).into());
            };
            let api = dynamic_api(ar, caps, client.clone(), Some(&namespace), false);

            let patch = Patch::Apply(&object);
            match api.patch(&name, &params, &patch).await {
                Ok(_) => debug!("Successfully applied {}", key),
                Err(e) => {
                    error!("Failed to apply {}: {}", key, e);
                    // Rollback: delete any namespaces we created
                    rollback_namespaces(&client, &created_namespaces).await;
                    return Err(Box::new(e));
                }
            }
        }
    } else {
        info!("No objects in desired state, will remove all existing objects in stack");
    }

    // Get existing resources with this stack ID after applying changes.
    // Scoped to watch_namespace so the prune set is what the agent can actually
    // manage under namespace-scoped RBAC.
    debug!("Fetching existing resources for stack {}", stack_id);
    let existing =
        get_all_objects_by_annotation(&client, STACK_LABEL, stack_id, watch_namespace).await?;
    debug!("Found {} existing resources", existing.len());

    // Prune objects that are no longer in the desired state. A single delete
    // failure must not abort the rest of the prune, so collect errors and
    // surface them at the end.
    let mut prune_errors: Vec<String> = Vec::new();
    for existing_obj in existing {
        let kind = existing_obj
            .types
            .as_ref()
            .map(|t| t.kind.clone())
            .unwrap_or_default();
        let namespace = existing_obj
            .metadata
            .namespace
            .as_deref()
            .or(watch_namespace)
            .unwrap_or("default")
            .to_string();
        let name = existing_obj
            .metadata
            .name
            .as_deref()
            .unwrap_or("")
            .to_string();
        let key = format!("{}:{}@{}", kind, name, namespace);

        // Skip if object has owner references (it is managed by another resource)
        if let Some(owner_refs) = &existing_obj.metadata.owner_references
            && !owner_refs.is_empty()
        {
            debug!("Skipping object {} with owner references", key);
            continue;
        }

        // Only prune objects THIS agent owns. The stack annotation alone is not
        // enough: another agent applying the same stack mid-rollout, or a
        // user-annotated object, can carry it. Deleting those would be
        // destroying resources we don't own (cf. delete_k8s_objects, which
        // enforces the same check before deleting).
        if !verify_object_ownership(&existing_obj, agent_id) {
            debug!("Skipping object {} not owned by agent {}", key, agent_id);
            continue;
        }

        // Delete if checksum doesn't match the new checksum
        let existing_checksum = existing_obj
            .metadata
            .annotations
            .as_ref()
            .and_then(|anns| anns.get(CHECKSUM_ANNOTATION))
            .map_or("".to_string(), |v| v.to_string());

        if existing_checksum != checksum {
            info!(
                "Deleting object {} (checksum mismatch: {} != {})",
                key, existing_checksum, checksum
            );
            if let Some(gvk) = existing_obj.types.as_ref() {
                let gvk = GroupVersionKind::try_from(gvk)?;
                if let Some((ar, caps)) = resolve_gvk_cached(&mut discovery, &client, &gvk).await? {
                    let api = dynamic_api(ar, caps, client.clone(), Some(&namespace), false);
                    let delete_name = name.clone();
                    let result = with_retries(
                        move || {
                            let api = api.clone();
                            let delete_name = delete_name.clone();
                            async move { api.delete(&delete_name, &DeleteParams::default()).await }
                        },
                        RetryConfig::default(),
                    )
                    .await;
                    match result {
                        Ok(_) => debug!("Successfully deleted {}", key),
                        Err(e) => {
                            error!("Failed to delete {}: {}", key, e);
                            prune_errors.push(format!("{key}: {e}"));
                        }
                    }
                }
            }
        } else {
            debug!("Keeping object {} (checksum matches: {})", key, checksum);
        }
    }

    if !prune_errors.is_empty() {
        return Err(format!(
            "prune failed for {} object(s): {}",
            prune_errors.len(),
            prune_errors.join("; ")
        )
        .into());
    }

    info!("Reconciliation completed successfully");
    Ok(())
}

/// Creates a Kubernetes client using either a provided kubeconfig path or default configuration.
///
/// # Arguments
/// * `kubeconfig_path` - Optional path to kubeconfig file
///
/// # Returns
/// * `Result<K8sClient, Box<dyn std::error::Error>>` - Kubernetes client or error
pub async fn create_k8s_client(
    kubeconfig_path: Option<&str>,
) -> Result<K8sClient, Box<dyn std::error::Error>> {
    // Set KUBECONFIG environment variable if path is provided
    if let Some(path) = kubeconfig_path {
        info!("Setting KUBECONFIG environment variable to: {}", path);
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("KUBECONFIG", path) };
    } else {
        info!("Using default Kubernetes configuration");
    }

    let client = K8sClient::try_default()
        .await
        .map_err(|e| format!("Failed to create Kubernetes client: {}", e))?;

    // Verify cluster connectivity using API server version (doesn't require RBAC permissions)
    match client.apiserver_version().await {
        Ok(version) => {
            info!(
                "Successfully connected to Kubernetes cluster (version: {}.{})",
                version.major, version.minor
            );
        }
        Err(e) => {
            error!("Failed to verify Kubernetes cluster connectivity: {}", e);
            return Err(format!("Failed to connect to Kubernetes cluster: {}", e).into());
        }
    }

    Ok(client)
}

/// Result of a lightweight Kubernetes API reachability probe (BROKKR-T-0227).
#[derive(Debug, Clone, Copy)]
pub struct K8sReachability {
    /// Whether the API server responded successfully.
    pub reachable: bool,
    /// Round-trip latency of the probe in milliseconds, when reachable.
    pub latency_ms: Option<i32>,
}

/// Probes whether the agent can reach its own Kubernetes API server.
///
/// Issues a `GET /version` (via [`Client::apiserver_version`]) — a cheap,
/// unauthenticated-equivalent call that requires no RBAC permissions — and
/// measures round-trip latency. This is the one fleet signal the broker cannot
/// compute itself; the agent self-reports it on the heartbeat cycle.
///
/// Any failure (network, auth, timeout) is treated as `reachable = false`
/// rather than propagated, so a probe failure degrades the reported signal
/// without disrupting the heartbeat.
pub async fn probe_k8s_reachability(client: &K8sClient) -> K8sReachability {
    let start = Instant::now();
    match client.apiserver_version().await {
        Ok(_) => {
            let latency_ms = i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);
            K8sReachability {
                reachable: true,
                latency_ms: Some(latency_ms),
            }
        }
        Err(e) => {
            warn!("Kubernetes API reachability probe failed: {}", e);
            K8sReachability {
                reachable: false,
                latency_ms: None,
            }
        }
    }
}
