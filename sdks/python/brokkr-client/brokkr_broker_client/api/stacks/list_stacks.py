from http import HTTPStatus
from typing import Any
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error_response import ErrorResponse
from ...models.stack import Stack
from ...types import UNSET, Response, Unset


def _get_kwargs(
    *,
    pak_id: None | Unset | UUID = UNSET,
    label: list[str] | Unset = UNSET,
) -> dict[str, Any]:

    params: dict[str, Any] = {}

    json_pak_id: None | str | Unset
    if isinstance(pak_id, Unset):
        json_pak_id = UNSET
    elif isinstance(pak_id, UUID):
        json_pak_id = str(pak_id)
    else:
        json_pak_id = pak_id
    params["pak_id"] = json_pak_id

    json_label: list[str] | Unset = UNSET
    if not isinstance(label, Unset):
        json_label = label

    params["label"] = json_label

    params = {k: v for k, v in params.items() if v is not UNSET and v is not None}

    _kwargs: dict[str, Any] = {
        "method": "get",
        "url": "/stacks",
        "params": params,
    }

    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> ErrorResponse | list[Stack] | None:
    if response.status_code == 200:
        response_200 = []
        _response_200 = response.json()
        for response_200_item_data in _response_200:
            response_200_item = Stack.from_dict(response_200_item_data)

            response_200.append(response_200_item)

        return response_200

    if response.status_code == 400:
        response_400 = ErrorResponse.from_dict(response.json())

        return response_400

    if response.status_code == 403:
        response_403 = ErrorResponse.from_dict(response.json())

        return response_403

    if response.status_code == 500:
        response_500 = ErrorResponse.from_dict(response.json())

        return response_500

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[ErrorResponse | list[Stack]]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    *,
    client: AuthenticatedClient,
    pak_id: None | Unset | UUID = UNSET,
    label: list[str] | Unset = UNSET,
) -> Response[ErrorResponse | list[Stack]]:
    """
    Args:
        pak_id (None | Unset | UUID):
        label (list[str] | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[ErrorResponse | list[Stack]]
    """

    kwargs = _get_kwargs(
        pak_id=pak_id,
        label=label,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    *,
    client: AuthenticatedClient,
    pak_id: None | Unset | UUID = UNSET,
    label: list[str] | Unset = UNSET,
) -> ErrorResponse | list[Stack] | None:
    """
    Args:
        pak_id (None | Unset | UUID):
        label (list[str] | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        ErrorResponse | list[Stack]
    """

    return sync_detailed(
        client=client,
        pak_id=pak_id,
        label=label,
    ).parsed


async def asyncio_detailed(
    *,
    client: AuthenticatedClient,
    pak_id: None | Unset | UUID = UNSET,
    label: list[str] | Unset = UNSET,
) -> Response[ErrorResponse | list[Stack]]:
    """
    Args:
        pak_id (None | Unset | UUID):
        label (list[str] | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[ErrorResponse | list[Stack]]
    """

    kwargs = _get_kwargs(
        pak_id=pak_id,
        label=label,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    *,
    client: AuthenticatedClient,
    pak_id: None | Unset | UUID = UNSET,
    label: list[str] | Unset = UNSET,
) -> ErrorResponse | list[Stack] | None:
    """
    Args:
        pak_id (None | Unset | UUID):
        label (list[str] | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        ErrorResponse | list[Stack]
    """

    return (
        await asyncio_detailed(
            client=client,
            pak_id=pak_id,
            label=label,
        )
    ).parsed
