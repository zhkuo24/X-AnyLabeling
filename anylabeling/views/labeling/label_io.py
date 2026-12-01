"""Unified annotation label I/O abstraction layer.

All annotation reading, writing, path resolution, and metadata inspection
should go through this module instead of hardcoding '.json' or calling
json.load/json.dump directly on label files.
"""

from __future__ import annotations

import json
import os
import os.path as osp
import re
import tempfile
from typing import Any, Dict, Optional

from anylabeling.build_profile import is_secure_build

PLAIN_LABEL_SUFFIX = ".json"
ENCRYPTED_LABEL_SUFFIX = ".xenc"

_CHECKED_FIELD_PATTERN = re.compile(r'"checked"\s*:\s*(true|false)')


class LabelCryptoError(Exception):
    """Structured exception for encrypted label / license failures."""

    def __init__(self, message: str, code: str = "crypto_error"):
        super().__init__(message)
        self.code = code


def get_crypto_module():
    """Import and return the native Rust xal_crypto extension module."""
    try:
        import xal_crypto  # type: ignore[import-not-found]
    except ImportError as exc:
        raise LabelCryptoError(
            "Native encryption module 'xal_crypto' is not installed in this build.",
            code="module_missing",
        ) from exc
    return xal_crypto


def _wrap_crypto_exception(exc: Exception) -> LabelCryptoError:
    if isinstance(exc, LabelCryptoError):
        return exc
    name = type(exc).__name__
    mapping = {
        "NotUnlockedError": "not_unlocked",
        "InvalidLicenseError": "invalid_license",
        "LicenseExpiredError": "license_expired",
        "ClockTamperedError": "clock_tampered",
        "InvalidPassphraseError": "invalid_passphrase",
        "ProjectMismatchError": "project_mismatch",
        "FileSealedError": "file_sealed",
        "IntegrityError": "integrity_error",
    }
    code = mapping.get(name, "crypto_error")
    return LabelCryptoError(str(exc), code=code)


def get_label_suffix() -> str:
    """Return active annotation file suffix ('.xenc' or '.json')."""
    return ENCRYPTED_LABEL_SUFFIX if is_secure_build() else PLAIN_LABEL_SUFFIX


def is_label_file(filename: str) -> bool:
    """Return True if filename has the active annotation file extension."""
    if not filename:
        return False
    return osp.splitext(filename)[1].lower() == get_label_suffix()


def resolve_label_path(
    image_path: str, output_dir: Optional[str] = None
) -> str:
    """Resolve the annotation file path corresponding to an image path."""
    suffix = get_label_suffix()
    if image_path.lower().endswith(suffix):
        label_file = image_path
    else:
        label_file = osp.splitext(image_path)[0] + suffix
    if output_dir:
        label_file = osp.join(output_dir, osp.basename(label_file))
    return label_file


def compute_label_meta(data: Dict[str, Any]) -> Dict[str, Any]:
    """Compute lightweight header metadata from an annotation dictionary."""
    shapes = data.get("shapes") or []
    flags = data.get("flags") or {}
    has_true_flag = (
        any(bool(v) for v in flags.values())
        if isinstance(flags, dict)
        else False
    )
    has_description = bool(str(data.get("description") or "").strip())
    annotated = bool(len(shapes) > 0 or has_true_flag or has_description)
    checked = data.get("checked", False) is True
    return {
        "annotated": annotated,
        "checked": checked,
        "shapes": len(shapes),
    }


def read_label_meta(label_file: str) -> Dict[str, Any]:
    """Read lightweight annotation metadata without full decryption in secure mode."""
    default_meta = {
        "exists": False,
        "annotated": False,
        "checked": False,
        "shapes": 0,
        "sealed": False,
        "project_id": "",
    }
    if not label_file or not osp.exists(label_file):
        return default_meta

    if is_secure_build():
        crypto = get_crypto_module()
        try:
            raw = crypto.read_meta(label_file)
        except Exception as exc:
            raise _wrap_crypto_exception(exc) from exc
        return {
            "exists": True,
            "annotated": bool(raw.get("annotated", False)),
            "checked": bool(raw.get("checked", False)),
            "shapes": int(raw.get("shapes", 0)),
            "sealed": bool(raw.get("sealed", False)),
            "project_id": str(raw.get("project_id", "")),
        }

    # Plaintext fast checked-field scan (mirrors historical performance)
    checked = False
    try:
        buffer = ""
        with open(label_file, "r", encoding="utf-8") as f:
            while True:
                chunk = f.read(8192)
                if not chunk:
                    break
                buffer = buffer[-32:] + chunk
                match = _CHECKED_FIELD_PATTERN.search(buffer)
                if match:
                    checked = match.group(1) == "true"
                    break
    except Exception:
        checked = False

    return {
        "exists": True,
        "annotated": True,
        "checked": checked,
        "shapes": 0,
        "sealed": False,
        "project_id": "",
    }


def load_label_data(label_file: str) -> Dict[str, Any]:
    """Load and parse an annotation file into a dictionary."""
    if is_secure_build():
        crypto = get_crypto_module()
        try:
            json_str = crypto.load_label_json(label_file)
        except Exception as exc:
            raise _wrap_crypto_exception(exc) from exc
        return json.loads(json_str)

    with open(label_file, "r", encoding="utf-8") as f:
        return json.load(f)


def save_label_data(label_file: str, data: Dict[str, Any]) -> None:
    """Atomically save an annotation dictionary to disk (encrypted in secure mode)."""
    if is_secure_build():
        crypto = get_crypto_module()
        json_str = json.dumps(data, ensure_ascii=False, indent=2)
        meta = compute_label_meta(data)
        try:
            crypto.save_label_json(
                label_file,
                json_str,
                annotated=meta["annotated"],
                checked=meta["checked"],
                shapes=meta["shapes"],
            )
        except Exception as exc:
            raise _wrap_crypto_exception(exc) from exc
        return

    temporary_file = None
    try:
        directory = osp.dirname(osp.abspath(label_file))
        os.makedirs(directory, exist_ok=True)
        fd, temporary_file = tempfile.mkstemp(
            prefix=".xal_",
            suffix=".tmp",
            dir=directory,
        )
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.flush()
            os.fsync(f.fileno())
        os.replace(temporary_file, label_file)
    finally:
        if temporary_file and osp.exists(temporary_file):
            try:
                os.remove(temporary_file)
            except OSError:
                pass


def is_license_unlocked() -> bool:
    """Return True if secure mode is disabled or an active project license is unlocked."""
    if not is_secure_build():
        return True
    crypto = get_crypto_module()
    return bool(crypto.is_unlocked())


def get_active_session_info() -> Optional[Dict[str, Any]]:
    """Return active project session info in secure mode, or None."""
    if not is_secure_build():
        return None
    crypto = get_crypto_module()
    return crypto.get_session_info()


def format_crypto_error(exc: Exception) -> str:
    """Format a crypto exception into a clear user-facing message."""
    if isinstance(exc, LabelCryptoError):
        code = exc.code
        detail = str(exc)
        if code == "not_unlocked":
            return "当前未解锁项目授权，请先导入项目授权文件（.xlic）并输入口令。"
        if code == "project_mismatch":
            return (
                f"项目授权不匹配，无法打开该加密标注文件。\n"
                f"请通过「安全 → 切换项目授权」导入对应项目的 .xlic 文件。\n\n详细信息：{detail}"
            )
        if code == "file_sealed":
            return (
                "该文件为已封存交付件，本地软件无法再次打开。\n"
                "仅支持由管理员使用公司主私钥统一解密。"
            )
        if code == "license_expired":
            return f"当前项目授权已过期，请联系管理员续期。\n\n详细信息：{detail}"
        if code == "clock_tampered":
            return f"检测到系统时间异常回调，请校准本机时钟后重试。\n\n详细信息：{detail}"
        if code == "invalid_passphrase":
            return "项目授权口令错误，请重新输入。"
        if code == "invalid_license":
            return f"授权文件格式无效或签名校验失败。\n\n详细信息：{detail}"
        if code == "integrity_error":
            return f"加密标注文件已损坏或被外部篡改，无法读取。\n\n详细信息：{detail}"
    return str(exc)
