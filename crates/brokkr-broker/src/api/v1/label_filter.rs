/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! The `label` query parameter of the list routes (BROKKR-T-0426).
//!
//! `GET /stacks?label=run:abc&label=env:ci` lists the stacks that have each
//! label. The parameter repeats, so the handler reads the query as pairs:
//! the `Query` extractor of axum 0.7 cannot put a repeated key in a field.

use crate::api::v1::error::ApiError;

/// The name of the query parameter.
pub const LABEL_PARAM: &str = "label";

/// The values of each `label` pair of a query, in order. A label is matched
/// as an exact string, so an empty one is refused: it can match nothing.
pub fn labels_from_query(pairs: &[(String, String)]) -> Result<Vec<String>, ApiError> {
    let mut labels = Vec::new();
    for (key, value) in pairs {
        if key != LABEL_PARAM {
            continue;
        }
        if value.trim().is_empty() {
            return Err(ApiError::bad_request(
                "invalid_label",
                "the label filter must not be empty",
            ));
        }
        labels.push(value.clone());
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(raw: &[(&str, &str)]) -> Vec<(String, String)> {
        raw.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn each_label_pair_is_kept_in_order() {
        let got = labels_from_query(&pairs(&[
            ("label", "run:abc"),
            ("pak_id", "x"),
            ("label", "env:ci"),
        ]))
        .unwrap();
        assert_eq!(got, vec!["run:abc".to_string(), "env:ci".to_string()]);
    }

    #[test]
    fn no_label_pair_gives_no_filter() {
        assert!(
            labels_from_query(&pairs(&[("status", "PENDING")]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_empty_label_is_refused() {
        assert!(labels_from_query(&pairs(&[("label", "")])).is_err());
        assert!(labels_from_query(&pairs(&[("label", " ")])).is_err());
    }
}
