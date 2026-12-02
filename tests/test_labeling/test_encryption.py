"""End-to-end tests for offline dual-slot annotation encryption, xal-admin CLI,
project isolation, delivery sealing, and SECURE_BUILD exfiltration hardening.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
from PIL import Image

from anylabeling import build_profile
from anylabeling.views.labeling import label_io
from anylabeling.views.labeling.label_file import LabelFile, LabelFileError

REPO_ROOT = Path(__file__).resolve().parents[2]


def _find_xal_admin() -> Path:
    candidates = [
        REPO_ROOT / "rust" / "target" / "release" / "xal-admin",
        REPO_ROOT / "rust" / "target" / "release" / "xal-admin.exe",
        REPO_ROOT / "rust" / "target" / "debug" / "xal-admin",
        REPO_ROOT / "rust" / "target" / "debug" / "xal-admin.exe",
    ]
    for path in candidates:
        if path.is_file():
            return path
    pytest.skip("xal-admin binary not built; run cargo build -p xal-admin")


def _create_dummy_image(path: Path) -> None:
    img = Image.new("RGB", (64, 48), color=(32, 64, 128))
    img.save(path)


def _init_keys(admin: Path, keys_dir: Path) -> dict:
    subprocess.run(
        [
            str(admin),
            "init",
            "--out-dir",
            str(keys_dir),
            "--master-kid",
            "master-test",
            "--sign-kid",
            "sign-test",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    master_pub = json.loads(
        (keys_dir / "master-test.pub").read_text(encoding="utf-8")
    )
    sign_pub = json.loads(
        (keys_dir / "sign-test.pub").read_text(encoding="utf-8")
    )
    return {
        "master_kid": master_pub["master_kid"],
        "master_pk": master_pub["public_b64"],
        "sign_kid": sign_pub["sign_kid"],
        "sign_pk": sign_pub["public_b64"],
        "sign_key_path": keys_dir / "sign-test.key",
        "keys_dir": keys_dir,
    }


def _issue_license(
    admin: Path,
    sign_key_path: Path,
    project: str,
    org: str,
    expires: str,
    passphrase: str,
    out_path: Path,
) -> Path:
    env = os.environ.copy()
    env["XAL_TEST_PASS"] = passphrase
    subprocess.run(
        [
            str(admin),
            "issue",
            "--sign-key",
            str(sign_key_path),
            "--master-kid",
            "master-test",
            "--project",
            project,
            "--org",
            org,
            "--expires",
            expires,
            "--out",
            str(out_path),
            "--passphrase-env",
            "XAL_TEST_PASS",
            "--fast-kdf-for-test",
        ],
        check=True,
        capture_output=True,
        text=True,
        env=env,
    )
    return out_path


@pytest.fixture
def crypto_env(tmp_path, monkeypatch):
    xal_crypto = pytest.importorskip("xal_crypto")
    admin = _find_xal_admin()
    keys_dir = tmp_path / "company_keys"
    sec_dir = tmp_path / "client_sec"
    keys = _init_keys(admin, keys_dir)
    xal_crypto.configure_for_test(
        keys["master_kid"],
        keys["master_pk"],
        keys["sign_kid"],
        keys["sign_pk"],
        str(sec_dir),
    )
    monkeypatch.setattr(build_profile, "SECURE_BUILD", True)
    yield {
        "xal_crypto": xal_crypto,
        "admin": admin,
        "keys": keys,
        "tmp_path": tmp_path,
        "sec_dir": sec_dir,
    }
    xal_crypto.lock(clear_remembered=True)


def test_full_encrypted_label_roundtrip_and_unified_decrypt(crypto_env):
    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    assert LabelFile.suffix == ".xenc"
    assert label_io.get_label_suffix() == ".xenc"

    lic_a = _issue_license(
        admin,
        keys["sign_key_path"],
        project="hospA-ivus-2026",
        org="Hospital A",
        expires="2030-12-31",
        passphrase="HospitalA-Secret-Pass",
        out_path=tmp_path / "hospA.xlic",
    )

    info = xal_crypto.unlock_with_license(
        str(lic_a), "HospitalA-Secret-Pass", remember=True
    )
    assert info["project_id"] == "hospA-ivus-2026"
    assert xal_crypto.is_unlocked()

    # Verify remembered session survives lock(clear_remembered=False)
    xal_crypto.lock(clear_remembered=False)
    assert not xal_crypto.is_unlocked()
    restored = xal_crypto.try_auto_unlock()
    assert restored is not None
    assert restored["project_id"] == "hospA-ivus-2026"

    # Save via LabelFile (uses label_io -> Rust AES-GCM + X25519 + zlib)
    work_dir = tmp_path / "work_a"
    work_dir.mkdir()
    img_path = work_dir / "frame_001.png"
    _create_dummy_image(img_path)
    label_path = Path(label_io.resolve_label_path(str(img_path)))
    assert label_path.suffix == ".xenc"

    lf = LabelFile()
    lf.save(
        filename=str(label_path),
        shapes=[
            {
                "label": "TCFA脂质斑块",
                "points": [[10.0, 12.0], [30.0, 12.0], [30.0, 28.0], [10.0, 28.0]],
                "shape_type": "rectangle",
                "flags": {},
                "description": "易损斑块测试",
                "group_id": 1,
                "difficult": False,
            }
        ],
        image_path="frame_001.png",
        image_height=48,
        image_width=64,
        other_data={"checked": True, "description": "高危帧"},
        flags={"易损": True},
    )

    # Disk content must be XAL1 binary ciphertext with no plaintext leakage
    raw = label_path.read_bytes()
    assert raw[:4] == b"XAL1"
    assert "TCFA脂质斑块".encode("utf-8") not in raw
    assert "高危帧".encode("utf-8") not in raw

    # Header-only fast meta read works without full decryption
    meta = label_io.read_label_meta(str(label_path))
    assert meta["exists"] is True
    assert meta["annotated"] is True
    assert meta["checked"] is True
    assert meta["shapes"] == 1
    assert meta["sealed"] is False
    assert meta["project_id"] == "hospA-ivus-2026"

    # Client can reopen and inspect/modify its own encrypted label
    loaded = LabelFile(str(label_path))
    assert len(loaded.shapes) == 1
    assert loaded.shapes[0].label == "TCFA脂质斑块"
    assert loaded.other_data["checked"] is True
    assert loaded.flags == {"易损": True}

    # Unified decryption via company master private key (no .xlic / passphrase needed!)
    dec_dir = tmp_path / "decrypted"
    subprocess.run(
        [
            str(admin),
            "decrypt",
            "--master-keys",
            str(keys["keys_dir"]),
            "--input",
            str(work_dir),
            "--output",
            str(dec_dir),
            "--copy-assets",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    dec_json = json.loads(
        (dec_dir / "frame_001.json").read_text(encoding="utf-8")
    )
    assert dec_json["shapes"][0]["label"] == "TCFA脂质斑块"
    assert dec_json["checked"] is True
    assert (dec_dir / "frame_001.png").is_file()


def test_cross_project_isolation_tamper_and_seal(crypto_env):
    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    lic_a = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-A",
        org="Hospital A",
        expires="2030-12-31",
        passphrase="PassA-123456",
        out_path=tmp_path / "a.xlic",
    )
    lic_b = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-B",
        org="Hospital B",
        expires="2030-12-31",
        passphrase="PassB-123456",
        out_path=tmp_path / "b.xlic",
    )

    # Wrong passphrase rejected
    with pytest.raises(xal_crypto.InvalidPassphraseError):
        xal_crypto.unlock_with_license(str(lic_a), "WrongPass", remember=False)

    # Project A writes a label
    xal_crypto.unlock_with_license(str(lic_a), "PassA-123456", remember=False)
    work_a = tmp_path / "work_a"
    work_a.mkdir()
    img_a = work_a / "001.png"
    _create_dummy_image(img_a)
    xenc_a = work_a / "001.xenc"
    label_io.save_label_data(
        str(xenc_a),
        {
            "version": "4.0.0",
            "flags": {},
            "checked": False,
            "shapes": [{"label": "plaque", "points": [[1, 1], [5, 5]], "shape_type": "polygon"}],
            "imagePath": "001.png",
            "imageData": None,
            "imageHeight": 48,
            "imageWidth": 64,
        },
    )

    # Tampered ciphertext fails integrity check
    tampered = work_a / "tampered.xenc"
    bad_bytes = bytearray(xenc_a.read_bytes())
    bad_bytes[-1] ^= 0xFF
    tampered.write_bytes(bytes(bad_bytes))
    with pytest.raises(label_io.LabelCryptoError) as exc_info:
        label_io.load_label_data(str(tampered))
    assert exc_info.value.code == "integrity_error"
    tampered.unlink()

    # Seal delivery copy
    delivery_a = tmp_path / "delivery_a"
    stats = xal_crypto.seal_directory(
        str(work_a), str(delivery_a), recursive=True, copy_assets=True
    )
    assert stats["sealed_files"] == 1
    assert stats["copied_assets"] == 1

    # Sealed copy cannot be opened even by Project A itself
    with pytest.raises(label_io.LabelCryptoError) as sealed_exc:
        label_io.load_label_data(str(delivery_a / "001.xenc"))
    assert sealed_exc.value.code == "file_sealed"

    # Original work_a/001.xenc is still editable by Project A
    assert label_io.load_label_data(str(xenc_a))["shapes"][0]["label"] == "plaque"

    # Switch to Project B: cannot open Project A's file
    xal_crypto.unlock_with_license(str(lic_b), "PassB-123456", remember=False)
    with pytest.raises(label_io.LabelCryptoError) as mismatch_exc:
        label_io.load_label_data(str(xenc_a))
    assert mismatch_exc.value.code == "project_mismatch"

    # Company master key decrypts the sealed delivery copy cleanly
    dec_sealed = tmp_path / "dec_sealed"
    subprocess.run(
        [
            str(admin),
            "decrypt",
            "--master-keys",
            str(keys["keys_dir"]),
            "--input",
            str(delivery_a),
            "--output",
            str(dec_sealed),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    data = json.loads((dec_sealed / "001.json").read_text(encoding="utf-8"))
    assert data["shapes"][0]["label"] == "plaque"


def test_expired_license_rejected(crypto_env):
    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    expired_lic = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-expired",
        org="Old Org",
        expires="2020-01-01",
        passphrase="ExpiredPass123",
        out_path=tmp_path / "expired.xlic",
    )
    with pytest.raises(xal_crypto.LicenseExpiredError):
        xal_crypto.unlock_with_license(
            str(expired_lic), "ExpiredPass123", remember=False
        )


def test_secure_build_blocks_cli_convert_and_export(monkeypatch):
    from anylabeling import app as app_module
    from anylabeling.views.labeling.utils import crop as crop_utils
    from anylabeling.views.labeling.utils import export as export_utils

    monkeypatch.setattr(build_profile, "SECURE_BUILD", True)
    monkeypatch.setattr(sys, "argv", ["xanylabeling", "convert"])

    with pytest.raises(SystemExit) as exc_info:
        app_module.main()
    assert exc_info.value.code == 2

    class _DummyWidget:
        def may_continue(self):
            raise AssertionError("export must be blocked before may_continue")

    assert export_utils._check_filename_exist(_DummyWidget()) is False
    assert crop_utils.save_crop(_DummyWidget()) is None


def test_secure_build_gui_menus_clipboard_and_preview(crypto_env, monkeypatch):
    from PyQt6 import QtWidgets

    from anylabeling import config as config_module
    from anylabeling.config import (
        get_config,
        get_work_directory,
        set_work_directory,
    )
    from anylabeling.views.mainwindow import MainWindow
    from anylabeling.views.labeling.widgets.file_dialog_preview import (
        FileDialogPreview,
    )

    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    lic = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-gui",
        org="GUI Hospital",
        expires="2030-12-31",
        passphrase="GuiPass-12345",
        out_path=tmp_path / "gui.xlic",
    )
    xal_crypto.unlock_with_license(str(lic), "GuiPass-12345", remember=False)

    app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])
    prev_work_dir = get_work_directory()
    set_work_directory(str(tmp_path))
    rc_path = tmp_path / ".xanylabelingrc"
    rc_path.write_text("{}\n", encoding="utf-8")
    monkeypatch.setattr(config_module, "current_config_file", str(rc_path))
    cfg = get_config(config_file_or_yaml=str(rc_path))
    cfg["system_clipboard"] = True
    win = MainWindow(app, config=cfg)
    widget = win.labeling_widget.view

    try:
        assert win._security_status_label is not None
        assert "proj-gui" in win._security_status_label.text()
        assert widget.menus.export.menuAction().isVisible() is False
        assert widget.menus.train.menuAction().isVisible() is False
        assert widget.menus.security is not None
        assert widget._config["system_clipboard"] is False
        assert widget.actions.use_system_clipboard.isEnabled() is False
        assert widget.actions.open_vqa not in widget.actions.tool
        assert widget.actions.open_chatbot not in widget.actions.tool

        # Attempting toggle_system_clipboard keeps it False
        widget.toggle_system_clipboard(True)
        assert widget._config["system_clipboard"] is False

        # FileDialogPreview must hide plaintext .json and show safe meta for .xenc
        plain_json = tmp_path / "secret.json"
        plain_json.write_text('{"secret":"SHOULD_NOT_SHOW"}', encoding="utf-8")
        xenc_path = tmp_path / "sample.xenc"
        label_io.save_label_data(
            str(xenc_path),
            {
                "version": "4.0.0",
                "flags": {},
                "checked": True,
                "shapes": [{"label": "secret_label", "points": [[1, 1]], "shape_type": "point"}],
                "imagePath": "sample.png",
                "imageData": None,
                "imageHeight": 10,
                "imageWidth": 10,
            },
        )
        preview = FileDialogPreview()
        try:
            preview.on_change(str(plain_json))
            assert preview.label_preview.isHidden() is True
            assert "SHOULD_NOT_SHOW" not in preview.label_preview.label.text()

            preview.on_change(str(xenc_path))
            assert preview.label_preview.isHidden() is False
            text = preview.label_preview.label.text()
            assert "proj-gui" in text
            assert "secret_label" not in text
        finally:
            preview.close()
    finally:
        win.hide()
        win.deleteLater()
        app.processEvents()
        set_work_directory(prev_work_dir)


def test_admin_encrypt_existing_json_editable_and_sealed(crypto_env):
    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    lic = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-migrate",
        org="Hospital M",
        expires="2030-12-31",
        passphrase="MigratePass-999",
        out_path=tmp_path / "migrate.xlic",
    )

    # Prepare an existing plaintext dataset directory (images + label JSON + non-label JSON)
    plain_dir = tmp_path / "existing_plain"
    plain_dir.mkdir()
    img_path = plain_dir / "case01.png"
    _create_dummy_image(img_path)
    orig_label = {
        "version": "4.0.0",
        "flags": {"高危": True},
        "checked": True,
        "shapes": [
            {
                "label": "腺瘤息肉",
                "points": [[5.0, 5.0], [20.0, 5.0], [20.0, 20.0], [5.0, 20.0]],
                "shape_type": "rectangle",
                "flags": {},
                "description": "已有历史标注",
                "group_id": None,
                "difficult": False,
            }
        ],
        "imagePath": "case01.png",
        "imageData": None,
        "imageHeight": 48,
        "imageWidth": 64,
    }
    (plain_dir / "case01.json").write_text(
        json.dumps(orig_label, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    # Non-label JSON should be skipped cleanly
    (plain_dir / "config.json").write_text('{"theme": "dark"}', encoding="utf-8")

    # 1. Editable pre-encryption for hospital review/edit
    hosp_dir = tmp_path / "for_hospital"
    env = os.environ.copy()
    env["XAL_MIGRATE_PASS"] = "MigratePass-999"
    subprocess.run(
        [
            str(admin),
            "encrypt",
            "--master-pub",
            str(keys["keys_dir"] / "master-test.pub"),
            "--sign-pub",
            str(keys["keys_dir"] / "sign-test.pub"),
            "--license",
            str(lic),
            "--input",
            str(plain_dir),
            "--output",
            str(hosp_dir),
            "--copy-assets",
            "--passphrase-env",
            "XAL_MIGRATE_PASS",
        ],
        check=True,
        capture_output=True,
        text=True,
        env=env,
    )

    assert (hosp_dir / "case01.png").is_file()
    assert (hosp_dir / "case01.xenc").is_file()
    assert not (hosp_dir / "case01.json").exists()
    assert not (hosp_dir / "config.xenc").exists()

    # Verify header metadata and client editable open/modify
    meta = label_io.read_label_meta(str(hosp_dir / "case01.xenc"))
    assert meta["project_id"] == "proj-migrate"
    assert meta["sealed"] is False
    assert meta["annotated"] is True
    assert meta["checked"] is True
    assert meta["shapes"] == 1

    xal_crypto.unlock_with_license(str(lic), "MigratePass-999", remember=False)
    loaded = LabelFile(str(hosp_dir / "case01.xenc"))
    assert len(loaded.shapes) == 1
    assert loaded.shapes[0].label == "腺瘤息肉"
    assert loaded.other_data["checked"] is True

    # 2. Sealed archive encryption (no license or passphrase needed)
    archive_dir = tmp_path / "sealed_archive"
    subprocess.run(
        [
            str(admin),
            "encrypt",
            "--master-pub",
            str(keys["keys_dir"] / "master-test.pub"),
            "--sealed",
            "--project",
            "legacy-archive-2025",
            "--input",
            str(plain_dir),
            "--output",
            str(archive_dir),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    assert (archive_dir / "case01.xenc").is_file()
    sealed_meta = label_io.read_label_meta(str(archive_dir / "case01.xenc"))
    assert sealed_meta["sealed"] is True
    assert sealed_meta["project_id"] == "legacy-archive-2025"

    # Client cannot open sealed archive
    with pytest.raises(label_io.LabelCryptoError) as exc_info:
        label_io.load_label_data(str(archive_dir / "case01.xenc"))
    assert exc_info.value.code in ("file_sealed", "project_mismatch")

    # Company master key decrypts sealed archive cleanly
    dec_dir = tmp_path / "dec_archive"
    subprocess.run(
        [
            str(admin),
            "decrypt",
            "--master-keys",
            str(keys["keys_dir"]),
            "--input",
            str(archive_dir),
            "--output",
            str(dec_dir),
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    recovered = json.loads((dec_dir / "case01.json").read_text(encoding="utf-8"))
    assert recovered["shapes"][0]["label"] == "腺瘤息肉"
    assert recovered["checked"] is True


def test_secure_mode_delete_last_shape_removes_xenc_and_unchecks(
    crypto_env, monkeypatch
):
    xal_crypto = crypto_env["xal_crypto"]
    admin = crypto_env["admin"]
    keys = crypto_env["keys"]
    tmp_path = crypto_env["tmp_path"]

    lic = _issue_license(
        admin,
        keys["sign_key_path"],
        project="proj-cleanup",
        org="Hospital C",
        expires="2030-12-31",
        passphrase="CleanupPass-999",
        out_path=tmp_path / "cleanup.xlic",
    )
    xal_crypto.unlock_with_license(str(lic), "CleanupPass-999", False)

    from PyQt6 import QtCore, QtWidgets
    from anylabeling import config as config_module
    from anylabeling.config import get_config, get_work_directory, set_work_directory
    from anylabeling.views.labeling.shape import Shape
    from anylabeling.views.mainwindow import MainWindow

    img_dir = tmp_path / "frames"
    img_dir.mkdir()
    img_path = img_dir / "001.png"
    _create_dummy_image(img_path)
    xenc_path = img_path.with_suffix(".xenc")

    app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])
    prev_work_dir = get_work_directory()
    set_work_directory(str(tmp_path / "work"))
    rc_path = tmp_path / "work" / ".xanylabelingrc"
    rc_path.parent.mkdir(parents=True, exist_ok=True)
    rc_path.write_text("{}\n", encoding="utf-8")
    monkeypatch.setattr(config_module, "current_config_file", str(rc_path))
    cfg = get_config(config_file_or_yaml=str(rc_path))
    cfg["auto_save"] = True
    cfg["delete_empty_label_file"] = True
    cfg["exif_scan_enabled"] = False
    win = MainWindow(app, config=cfg, filename=str(img_dir))
    win.show()
    app.processEvents()
    view = win.labeling_widget.view

    try:
        item = view._current_file_item()
        assert item is not None
        assert item.checkState() == QtCore.Qt.CheckState.Unchecked
        assert not xenc_path.exists()

        shape = Shape(label="guidewire", shape_type="rectangle")
        for x, y in ((4, 4), (30, 4), (30, 30), (4, 30)):
            shape.add_point(QtCore.QPointF(x, y))
        shape.close()
        view.canvas.shapes.append(shape)
        view.canvas.store_shapes()
        view.add_label(shape)
        view.set_dirty()

        assert xenc_path.exists(), (
            f"missing {xenc_path}; dir={list(img_dir.iterdir())} "
            f"image_path={view.image_path!r} dirty={view.dirty} "
            f"auto_save={view._config.get('auto_save')}"
        )
        assert not img_path.with_suffix(".json").exists()
        assert item.checkState() == QtCore.Qt.CheckState.Checked

        # Deleting the only shape removes .xenc and unchecks the item
        view.canvas.selected_shapes = [shape]
        view.delete_selected_shape()

        assert not xenc_path.exists()
        assert item.checkState() == QtCore.Qt.CheckState.Unchecked
        assert view.label_file is None

        # Re-adding a shape recreates .xenc and re-checks the item
        shape2 = Shape(label="guidewire", shape_type="rectangle")
        for x, y in ((4, 4), (30, 4), (30, 30), (4, 30)):
            shape2.add_point(QtCore.QPointF(x, y))
        shape2.close()
        view.canvas.shapes.append(shape2)
        view.add_label(shape2)
        view.set_dirty()
        assert xenc_path.exists()
        assert item.checkState() == QtCore.Qt.CheckState.Checked
    finally:
        win.hide()
        win.deleteLater()
        app.processEvents()
        set_work_directory(prev_work_dir)



