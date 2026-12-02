import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
_SETTINGS_ROOT = tempfile.mkdtemp(prefix="xany-autoload-labels-settings-")
os.environ["XDG_CONFIG_HOME"] = _SETTINGS_ROOT

try:
    from PyQt6 import QtGui, QtWidgets

    from anylabeling import config as anylabeling_config
    from anylabeling.config import get_config, set_work_directory
    from anylabeling.resources import resources  # noqa: F401
    from anylabeling.views.mainwindow import MainWindow

    PYQT_AVAILABLE = True
except Exception:
    PYQT_AVAILABLE = False


def _create_image(path: Path, width: int = 48, height: int = 32):
    path.parent.mkdir(parents=True, exist_ok=True)
    image = QtGui.QImage(width, height, QtGui.QImage.Format.Format_RGB32)
    image.fill(QtGui.QColor(30, 60, 90))
    if not image.save(str(path)):
        raise AssertionError(f"failed to write {path}")


def _dialog_labels(view):
    return [
        view.label_dialog.label_list.item(i).text()
        for i in range(view.label_dialog.label_list.count())
    ]


def _unique_labels(view):
    return [
        view.unique_label_list.item(i).data(256)
        for i in range(view.unique_label_list.count())
    ]


def _flag_names(view):
    return [
        view.flag_widget.item(i).text()
        for i in range(view.flag_widget.count())
    ]


@unittest.skipUnless(
    PYQT_AVAILABLE, "PyQt6 is required for auto-load directory label tests"
)
class TestAutoLoadDirLabels(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory(prefix="xany-autoload-")
        self.windows = []
        self.app = QtWidgets.QApplication.instance()
        if self.app is None:
            self.app = QtWidgets.QApplication([])
        self.app.setQuitOnLastWindowClosed(False)

    def tearDown(self):
        for window in self.windows:
            window.hide()
            window.deleteLater()
        self.app.processEvents()
        self.temp_dir.cleanup()

    def _open_window(self, target_path: Path, *, auto_load: bool = True):
        work_dir = Path(self.temp_dir.name) / f"work-{len(self.windows)}"
        set_work_directory(str(work_dir))
        anylabeling_config.current_config_file = "{}"
        config = get_config("{}")
        config["auto_load_dir_labels"] = auto_load
        config["exif_scan_enabled"] = False
        config["sort_labels"] = False
        window = MainWindow(self.app, config=config, filename=str(target_path))
        window.resize(1000, 720)
        window.show()
        self.app.processEvents()
        self.windows.append(window)
        return window.labeling_widget.view

    def test_auto_loads_from_ancestor_root_and_switches_projects(self):
        root = Path(self.temp_dir.name)

        # Project A: labels.txt (with UTF-8 BOM, comments, duplicates) + flags.txt at root,
        # images nested 2 levels deep (project_a/weidaoguan/case01/0000.png)
        proj_a = root / "project_a"
        proj_a_sub = proj_a / "weidaoguan" / "case01"
        _create_image(proj_a_sub / "0000.png")
        (proj_a / "labels.txt").write_bytes(
            "\ufeff# IVUS labels\n1 外弹性膜\n2 管腔\n\n16 分支管腔\n2 管腔\n导丝中心\n".encode(
                "utf-8"
            )
        )
        (proj_a / "flags.txt").write_text(
            "guidewire_done\nbranch_absent\n", encoding="utf-8"
        )

        # Project B: different labels.txt, NO flags.txt
        proj_b = root / "project_b"
        _create_image(proj_b / "endo_01.png")
        (proj_b / "labels.txt").write_text(
            "腺瘤息肉\n早癌\n", encoding="utf-8"
        )

        # Project C: neither labels.txt nor flags.txt
        proj_c = root / "project_c"
        _create_image(proj_c / "plain_01.png")

        # 1. Open nested subfolder inside Project A -> finds root labels.txt & flags.txt
        view = self._open_window(proj_a_sub)
        expected_a = ["1 外弹性膜", "2 管腔", "16 分支管腔", "导丝中心"]
        self.assertEqual(_dialog_labels(view), expected_a)
        self.assertEqual(_unique_labels(view), expected_a)
        self.assertEqual(_flag_names(view), ["guidewire_done", "branch_absent"])
        self.assertFalse(view.flag_dock.isHidden())

        # 2. Switch to Project B -> replaces labels, clears Project A's flags
        self.assertTrue(view.import_image_folder(str(proj_b)))
        self.assertEqual(_dialog_labels(view), ["腺瘤息肉", "早癌"])
        self.assertEqual(_unique_labels(view), ["腺瘤息肉", "早癌"])
        self.assertEqual(_flag_names(view), [])
        self.assertTrue(view.flag_dock.isHidden())

        # 3. Switch to Project C (no presets) -> clears Project B's labels cleanly
        self.assertTrue(view.import_image_folder(str(proj_c)))
        self.assertEqual(_dialog_labels(view), [])
        self.assertEqual(_unique_labels(view), [])
        self.assertEqual(_flag_names(view), [])

    def test_closest_labels_txt_overrides_parent_and_single_file_open_works(self):
        root = Path(self.temp_dir.name)
        proj = root / "proj"
        sub = proj / "sub_override"
        img = sub / "001.png"
        _create_image(img)
        (proj / "labels.txt").write_text("root_label\n", encoding="utf-8")
        (sub / "labels.txt").write_text("sub_label_1\nsub_label_2\n", encoding="utf-8")

        view = self._open_window(img)
        self.assertEqual(_dialog_labels(view), ["sub_label_1", "sub_label_2"])
        self.assertEqual(_unique_labels(view), ["sub_label_1", "sub_label_2"])

    def test_can_disable_auto_load_via_config(self):
        root = Path(self.temp_dir.name)
        proj = root / "proj_disabled"
        _create_image(proj / "001.png")
        (proj / "labels.txt").write_text("should_not_load\n", encoding="utf-8")
        (proj / "flags.txt").write_text("flag_disabled\n", encoding="utf-8")

        view = self._open_window(proj, auto_load=False)
        self.assertEqual(_dialog_labels(view), [])
        self.assertEqual(_unique_labels(view), [])
        self.assertEqual(_flag_names(view), [])


if __name__ == "__main__":
    unittest.main()
