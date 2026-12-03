"""Provider failures shared by the wire gateway and its callers."""


class ProviderUnavailableError(ValueError):
    """The configured provider cannot currently accept inference requests."""


class ProviderAuthenticationError(RuntimeError):
    """Safe authentication failure exposed by a provider bridge."""

    def __init__(
        self, message: str, *, code: str = "provider_authentication_error", status_code: int = 502,
        relogin_required: bool = False,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.status_code = status_code
        self.relogin_required = relogin_required


class ProviderHTTPError(RuntimeError):
    def __init__(self, status_code: int, model_name: str, body: object) -> None:
        self.status_code = status_code
        self.model_name = model_name
        self.body = body
        super().__init__(f"Provider HTTP {status_code} for {model_name}: {body}")


class NativeTurnOpeningError(RuntimeError):
    """The provider rejected the request before any bytes reached the native loop."""

    def __init__(self, cause: Exception) -> None:
        super().__init__(str(cause))
        self.failure = cause


class NativeTurnStreamError(RuntimeError):
    """A native provider turn failed after emitting a model fragment."""
