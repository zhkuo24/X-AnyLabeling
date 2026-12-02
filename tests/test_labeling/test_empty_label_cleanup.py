import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
_SETTINGS_ROOT = tempfile.mkdtemp(prefix="xany-empty-cleanup-settings-")
os.environ["XDG_CONFIG_HOME"] = _SETTINGS_ROOT

try:
    from PyQt6 import QtCore, QtGui, QtWidgets

    from anylabeling import config as anylabeling_config
    from anylabeling.config import get_config, set_work_directory
    from anylabeling.resources import resources  # noqa: F401
    from anylabeling.views.labeling.shape import Shape
    from anylabeling.views.mainwindow import MainWindow

    PYQT_AVAILABLE = True
except Exception:
    PYQT_AVAILABLE = False


def _create_image(path: Path, width: int = 64, height: int = 48):
    image = QtGui.QImage(width, height, QtGui.QImage.Format.Format_RGB32)
    image.fill(QtGui.QColor(40, 80, 120))
    if not image.save(str(path)):
        raise AssertionError(f"failed to write {path}")


def _make_rect(label: str = "guidewire"):
    shape = Shape(label=label, shape_type="rectangle")
    for x, y in ((8, 8), (40, 8), (40, 32), (8, 32)):
        shape.add_point(QtCore.QPointF(x, y))
    shape.close()
    return shape


@unittest.skipUnless(
    PYQT_AVAILABLE, "PyQt6 is required for empty label cleanup tests"
)
class TestEmptyLabelCleanup(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory(prefix="xany-empty-clean-")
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

    def _open_folder(
        self,
        *,
        auto_save: bool = True,
        delete_empty_label_file: bool = True,
        flags=None,
    ):
        root = Path(self.temp_dir.name) / f"case-{len(self.windows)}"
        frame_dir = root / "frames"
        frame_dir.mkdir(parents=True)
        img = frame_dir / "001.png"
        _create_image(img)

        set_work_directory(str(root / "settings"))
        anylabeling_config.current_config_file = "{}"
        config = get_config("{}")
        config["auto_save"] = auto_save
        config["delete_empty_label_file"] = delete_empty_label_file
        config["keep_prev"] = False
        config["exif_scan_enabled"] = False
        if flags is not None:
            config["flags"] = flags

        window = MainWindow(self.app, config=config, filename=str(frame_dir))
        window.resize(1000, 720)
        window.show()
        self.app.processEvents()
        self.windows.append(window)
        return window.labeling_widget.view, img

    def test_delete_last_shape_removes_empty_label_and_unchecks_item(self):
        view, img = self._open_folder(auto_save=True, delete_empty_label_file=True)
        label_path = img.with_suffix(".json")
        item = view._current_file_item()
        self.assertIsNotNone(item)
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Unchecked)
        self.assertFalse(label_path.exists())

        # Draw a shape -> autosaves label file and checks file list item
        shape = _make_rect("guidewire")
        view.canvas.shapes.append(shape)
        view.canvas.store_shapes()
        view.add_label(shape)
        view.set_dirty()

        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)
        self.assertTrue(view.actions.delete_file.isEnabled())

        # Delete the only shape -> empty label file removed & item unchecked
        view.canvas.selected_shapes = [shape]
        view.delete_selected_shape()

        self.assertFalse(label_path.exists())
        self.assertIsNone(view.label_file)
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Unchecked)
        self.assertFalse(view.actions.delete_file.isEnabled())
        self.assertFalse(view.dirty)

        # Adding a new shape afterward recreates the label file and re-checks item
        shape2 = _make_rect("guidewire")
        view.canvas.shapes.append(shape2)
        view.add_label(shape2)
        view.set_dirty()
        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)
        self.assertEqual(len(view.label_list), 1)

    def test_preserves_empty_shapes_when_checked_flag_or_description_present(self):
        view, img = self._open_folder(
            auto_save=True,
            delete_empty_label_file=True,
            flags=["negative_frame"],
        )
        label_path = img.with_suffix(".json")
        item = view._current_file_item()

        # 1) Mark as checked with no shapes -> keeps label file and stays Checked
        view.set_annotation_checked(True)
        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)

        # Unchecking with no shapes/flags/description -> removes empty label file
        view.set_annotation_checked(False)
        self.assertFalse(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Unchecked)

        # 2) Image-level flag checked -> keeps label file
        flag_item = view.flag_widget.item(0)
        self.assertIsNotNone(flag_item)
        flag_item.setCheckState(QtCore.Qt.CheckState.Checked)
        view.set_dirty()
        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)

        # Uncheck flag -> removes empty label file
        flag_item.setCheckState(QtCore.Qt.CheckState.Unchecked)
        view.set_dirty()
        self.assertFalse(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Unchecked)

        # 3) Non-empty description -> keeps label file
        view.other_data["description"] = "no lesion visible"
        view.set_dirty()
        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)

        # Clearing description -> removes empty label file
        view.other_data["description"] = "   "
        view.set_dirty()
        self.assertFalse(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Unchecked)

    def test_can_disable_empty_label_cleanup_via_config(self):
        view, img = self._open_folder(
            auto_save=True, delete_empty_label_file=False
        )
        label_path = img.with_suffix(".json")
        item = view._current_file_item()

        shape = _make_rect("guidewire")
        view.canvas.shapes.append(shape)
        view.add_label(shape)
        view.set_dirty()
        self.assertTrue(label_path.exists())

        view.canvas.selected_shapes = [shape]
        view.delete_selected_shape()

        self.assertTrue(label_path.exists())
        self.assertEqual(item.checkState(), QtCore.Qt.CheckState.Checked)


if __name__ == "__main__":
    unittest.main()
