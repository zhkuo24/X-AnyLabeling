"""Compile-time build profile controlling secure annotation encryption mode.

In the public repository, SECURE_BUILD defaults to False so standard
development and regression tests run against plaintext .json label files
without requiring a project license.

Secure release builds overwrite SECURE_BUILD = True prior to packaging so
the flag is baked into bytecode and cannot be toggled by user settings or
environment variables at runtime.
"""

SECURE_BUILD: bool = False


def is_secure_build() -> bool:
    """Return True when running a secure encrypted build."""
    return bool(SECURE_BUILD)
