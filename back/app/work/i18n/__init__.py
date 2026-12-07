"""Work-module catalog aggregated by ``core.i18n``."""

from . import en, fr, zh

messages = {"en": en.default, "fr": fr.default, "zh": zh.default}

__all__ = ["messages"]
