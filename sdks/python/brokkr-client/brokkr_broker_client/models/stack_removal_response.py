from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field
from dateutil.parser import isoparse

from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.stack_removal_report import StackRemovalReport


T = TypeVar("T", bound="StackRemovalResponse")


@_attrs_define
class StackRemovalResponse:
    """Where the removal of a stack is.

    Attributes:
        agents (list[UUID]): The agents that serve the stack now, sorted by id. Empty after the
            delete: read it before the delete to know which agents must report.
        reports (list[StackRemovalReport]): The newest removal report of each agent, sorted by agent id.
        stack_id (UUID): The stack.
        deleted_at (datetime.datetime | None | Unset): When the stack was deleted; null while it is not deleted.
    """

    agents: list[UUID]
    reports: list[StackRemovalReport]
    stack_id: UUID
    deleted_at: datetime.datetime | None | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        agents = []
        for agents_item_data in self.agents:
            agents_item = str(agents_item_data)
            agents.append(agents_item)

        reports = []
        for reports_item_data in self.reports:
            reports_item = reports_item_data.to_dict()
            reports.append(reports_item)

        stack_id = str(self.stack_id)

        deleted_at: None | str | Unset
        if isinstance(self.deleted_at, Unset):
            deleted_at = UNSET
        elif isinstance(self.deleted_at, datetime.datetime):
            deleted_at = self.deleted_at.isoformat()
        else:
            deleted_at = self.deleted_at

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "agents": agents,
                "reports": reports,
                "stack_id": stack_id,
            }
        )
        if deleted_at is not UNSET:
            field_dict["deleted_at"] = deleted_at

        return field_dict

    @classmethod
    def from_dict(cls: type[T], src_dict: Mapping[str, Any]) -> T:
        from ..models.stack_removal_report import StackRemovalReport

        d = dict(src_dict)
        agents = []
        _agents = d.pop("agents")
        for agents_item_data in _agents:
            agents_item = UUID(agents_item_data)

            agents.append(agents_item)

        reports = []
        _reports = d.pop("reports")
        for reports_item_data in _reports:
            reports_item = StackRemovalReport.from_dict(reports_item_data)

            reports.append(reports_item)

        stack_id = UUID(d.pop("stack_id"))

        def _parse_deleted_at(data: object) -> datetime.datetime | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                deleted_at_type_0 = isoparse(data)

                return deleted_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None | Unset, data)

        deleted_at = _parse_deleted_at(d.pop("deleted_at", UNSET))

        stack_removal_response = cls(
            agents=agents,
            reports=reports,
            stack_id=stack_id,
            deleted_at=deleted_at,
        )

        stack_removal_response.additional_properties = d
        return stack_removal_response

    @property
    def additional_keys(self) -> list[str]:
        return list(self.additional_properties.keys())

    def __getitem__(self, key: str) -> Any:
        return self.additional_properties[key]

    def __setitem__(self, key: str, value: Any) -> None:
        self.additional_properties[key] = value

    def __delitem__(self, key: str) -> None:
        del self.additional_properties[key]

    def __contains__(self, key: str) -> bool:
        return key in self.additional_properties
