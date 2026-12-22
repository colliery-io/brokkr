from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.agent_event import AgentEvent
from ...models.error_response import ErrorResponse
from ...models.stack_removal_request import StackRemovalRequest
from ...types import Response


def _get_kwargs(
    id: UUID,
    stack_id: UUID,
    *,
    body: StackRemovalRequest,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/agents/{id}/stacks/{stack_id}/removal".format(
            id=quote(str(id), safe=""),
            stack_id=quote(str(stack_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> AgentEvent | ErrorResponse | None:
    if response.status_code == 201:
        response_201 = AgentEvent.from_dict(response.json())

        return response_201

    if response.status_code == 400:
        response_400 = ErrorResponse.from_dict(response.json())

        return response_400

    if response.status_code == 403:
        response_403 = ErrorResponse.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = ErrorResponse.from_dict(response.json())

        return response_404

    if response.status_code == 409:
        response_409 = ErrorResponse.from_dict(response.json())

        return response_409

    if response.status_code == 500:
        response_500 = ErrorResponse.from_dict(response.json())

        return response_500

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[AgentEvent | ErrorResponse]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    id: UUID,
    stack_id: UUID,
    *,
    client: AuthenticatedClient,
    body: StackRemovalRequest,
) -> Response[AgentEvent | ErrorResponse]:
    """
    Args:
        id (UUID):
        stack_id (UUID):
        body (StackRemovalRequest): The report of an agent: it removed the resources of a deleted
            stack, or it
            failed to.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AgentEvent | ErrorResponse]
    """

    kwargs = _get_kwargs(
        id=id,
        stack_id=stack_id,
        body=body,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    id: UUID,
    stack_id: UUID,
    *,
    client: AuthenticatedClient,
    body: StackRemovalRequest,
) -> AgentEvent | ErrorResponse | None:
    """
    Args:
        id (UUID):
        stack_id (UUID):
        body (StackRemovalRequest): The report of an agent: it removed the resources of a deleted
            stack, or it
            failed to.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AgentEvent | ErrorResponse
    """

    return sync_detailed(
        id=id,
        stack_id=stack_id,
        client=client,
        body=body,
    ).parsed


async def asyncio_detailed(
    id: UUID,
    stack_id: UUID,
    *,
    client: AuthenticatedClient,
    body: StackRemovalRequest,
) -> Response[AgentEvent | ErrorResponse]:
    """
    Args:
        id (UUID):
        stack_id (UUID):
        body (StackRemovalRequest): The report of an agent: it removed the resources of a deleted
            stack, or it
            failed to.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AgentEvent | ErrorResponse]
    """

    kwargs = _get_kwargs(
        id=id,
        stack_id=stack_id,
        body=body,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    id: UUID,
    stack_id: UUID,
    *,
    client: AuthenticatedClient,
    body: StackRemovalRequest,
) -> AgentEvent | ErrorResponse | None:
    """
    Args:
        id (UUID):
        stack_id (UUID):
        body (StackRemovalRequest): The report of an agent: it removed the resources of a deleted
            stack, or it
            failed to.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AgentEvent | ErrorResponse
    """

    return (
        await asyncio_detailed(
            id=id,
            stack_id=stack_id,
            client=client,
            body=body,
        )
    ).parsed
