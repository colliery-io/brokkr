---
name: brokkr-about
description: Use when the user asks what Brokkr is, how its parts fit together (broker, agent, stack, generator, PAK, work order), or where its documentation is. Gives a short map of Brokkr and links to the docs site.
---

# About Brokkr

Brokkr is a control plane that distributes Kubernetes objects to many clusters.

- The **broker** keeps the desired state. It serves the REST API and the operator console.
- An **agent** runs in each cluster. It pulls the desired state from the broker, applies it, and reports health and events back.
- A **stack** is a named set of Kubernetes objects. Each new deployment object of a stack is its new desired state. Labels and annotations on stacks and agents select the clusters that get a stack.
- A **generator** is a client, such as a CI pipeline, that owns stacks. It authenticates with its own PAK (Prefixed API Key).
- A **work order** runs a transient job on the agents, such as a build or a test.

The `brokkr` CLI (crate `brokkr-cli`) applies a folder of manifests as the desired state of a stack. The Rust, Python and TypeScript SDKs call the same REST API.

## Where to read more

Do not copy the docs into an answer. Link the page.

- Documentation: https://colliery-io.github.io/brokkr/
- Getting started: https://colliery-io.github.io/brokkr/tutorials/getting-started/
- The CLI: https://colliery-io.github.io/brokkr/how-to/cli-apply/
- Work orders: https://colliery-io.github.io/brokkr/how-to/work-orders/
- Source: https://github.com/colliery-io/brokkr
