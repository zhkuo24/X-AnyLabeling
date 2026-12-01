import json

from PyQt6 import QtCore, QtGui, QtWidgets

from ....build_profile import is_secure_build
from .. import label_io, utils
from ..label_file import LabelFile


class ScrollAreaPreview(QtWidgets.QScrollArea):
    def __init__(self, *args, **kwargs):
        super(ScrollAreaPreview, self).__init__(*args, **kwargs)

        self.setWidgetResizable(True)

        content = QtWidgets.QWidget(self)
        self.setWidget(content)

        layout = QtWidgets.QVBoxLayout(content)

        self.label = QtWidgets.QLabel(content)
        self.label.setWordWrap(True)

        layout.addWidget(self.label)

    def set_text(self, text):
        self.label.setText(text)

    def set_pixmap(self, pixmap):
        self.label.setPixmap(pixmap)

    def clear(self):
        self.label.clear()


class FileDialogPreview(QtWidgets.QFileDialog):
    def __init__(self, *args, **kwargs):
        super(FileDialogPreview, self).__init__(*args, **kwargs)
        self.setOption(self.Option.DontUseNativeDialog, True)

        self.label_preview = ScrollAreaPreview(self)
        self.label_preview.setFixedSize(300, 300)
        self.label_preview.setHidden(True)

        box = QtWidgets.QVBoxLayout()
        box.addWidget(self.label_preview)
        box.addStretch()

        self.setFixedSize(self.width() + 300, self.height())
        self.layout().addLayout(box, 1, 3, 1, 1)
        self.currentChanged.connect(self.on_change)

    def on_change(self, path):
        if is_secure_build():
            if path.lower().endswith(".xenc"):
                try:
                    meta = label_io.read_label_meta(path)
                    status = "已封存交付件" if meta.get("sealed") else "加密可编辑"
                    checked = "已复核" if meta.get("checked") else "未复核"
                    text = (
                        f"加密标注文件 (.xenc)\n\n"
                        f"项目 ID: {meta.get('project_id', '-')}\n"
                        f"文件状态: {status}\n"
                        f"复核状态: {checked}\n"
                        f"标注目标数: {meta.get('shapes', 0)}"
                    )
                except Exception as exc:
                    text = label_io.format_crypto_error(exc)
                self.label_preview.set_text(text)
                self.label_preview.label.setAlignment(
                    QtCore.Qt.AlignmentFlag.AlignLeft
                    | QtCore.Qt.AlignmentFlag.AlignTop
                )
                self.label_preview.setHidden(False)
                return
            if path.lower().endswith(".json"):
                self.label_preview.clear()
                self.label_preview.setHidden(True)
                return

        if path.lower().endswith(".json"):
            with open(path, "r") as f:
                data = json.load(f)
                self.label_preview.set_text(
                    json.dumps(data, indent=4, sort_keys=False)
                )
            self.label_preview.label.setAlignment(
                QtCore.Qt.AlignmentFlag.AlignLeft
                | QtCore.Qt.AlignmentFlag.AlignTop
            )
            self.label_preview.setHidden(False)
        else:
            image_data = LabelFile.load_image_file(path)
            image = (
                utils.img_data_to_qimage(image_data, path)
                if image_data
                else None
            )
            if image is None or image.isNull():
                self.label_preview.clear()
                self.label_preview.setHidden(True)
            else:
                pixmap = QtGui.QPixmap.fromImage(image)
                self.label_preview.set_pixmap(
                    pixmap.scaled(
                        self.label_preview.width() - 30,
                        self.label_preview.height() - 30,
                        QtCore.Qt.AspectRatioMode.KeepAspectRatio,
                        QtCore.Qt.TransformationMode.SmoothTransformation,
                    )
                )
                self.label_preview.label.setAlignment(
                    QtCore.Qt.AlignmentFlag.AlignCenter
                )
                self.label_preview.setHidden(False)
