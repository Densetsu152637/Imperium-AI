"""Pipelines. `fake` is always present; real ones arrive with P9/M3 and register here."""

from imperium_media.pipelines.fake import Cancelled, FakePipelines

__all__ = ["Cancelled", "FakePipelines"]
