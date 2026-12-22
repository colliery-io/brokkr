/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! # Brokkr Agent
//!
//! Brokkr Agent is a Kubernetes-native component responsible for managing and orchestrating
//! deployments across clusters.
//!
//! For detailed documentation, including architecture, components, and implementation details,
//! see the [Brokkr Documentation](https://brokkr.io/explanation/architecture).

pub mod broker;
pub mod broker_sdk;
pub mod broker_ws;
pub mod cli;
pub mod deployment_health;
pub mod diagnostics;
pub mod health;
pub mod k8s;
pub mod kube_events;
pub mod managed_stacks;
pub mod metrics;
pub mod pod_logs;
pub mod utils;
pub mod webhooks;
pub mod work_order_marks;
pub mod work_orders;
