"""Project license unlock and delivery sealing dialogs for secure builds."""

from __future__ import annotations

import os.path as osp
from typing import Any, Dict, Optional

from PyQt6 import QtCore, QtGui, QtWidgets

from .. import label_io


class LicenseUnlockDialog(QtWidgets.QDialog):
    """Modal dialog for importing a .xlic project license and entering passphrase."""

    def __init__(
        self,
        parent: Optional[QtWidgets.QWidget] = None,
        notice: str = "",
        allow_cancel: bool = True,
    ):
        super().__init__(parent)
        self.session_info: Optional[Dict[str, Any]] = None
        self._allow_cancel = allow_cancel
        self.setWindowTitle(self.tr("项目授权解锁"))
        self.setMinimumWidth(480)
        self.setAcceptDrops(True)
        self._init_ui(notice)

    def _init_ui(self, notice: str) -> None:
        layout = QtWidgets.QVBoxLayout(self)
        layout.setSpacing(12)

        intro = QtWidgets.QLabel(
            self.tr(
                "当前为加密标注版，请导入管理员签发的项目授权文件（.xlic）并输入项目口令。\n"
                "支持直接将 .xlic 文件拖入本窗口。"
            )
        )
        intro.setWordWrap(True)
        layout.addWidget(intro)

        if notice:
            notice_label = QtWidgets.QLabel(notice)
            notice_label.setWordWrap(True)
            notice_label.setStyleSheet(
                "color: #b45309; background: #fef3c7; padding: 8px; border-radius: 4px;"
            )
            layout.addWidget(notice_label)

        form = QtWidgets.QFormLayout()
        form.setSpacing(10)

        file_row = QtWidgets.QHBoxLayout()
        self.xlic_edit = QtWidgets.QLineEdit()
        self.xlic_edit.setPlaceholderText(self.tr("选择或拖入 *.xlic 项目授权文件"))
        browse_btn = QtWidgets.QPushButton(self.tr("浏览..."))
        browse_btn.clicked.connect(self._browse_xlic)
        file_row.addWidget(self.xlic_edit)
        file_row.addWidget(browse_btn)
        form.addRow(self.tr("授权文件:"), file_row)

        pass_row = QtWidgets.QHBoxLayout()
        self.pass_edit = QtWidgets.QLineEdit()
        self.pass_edit.setEchoMode(QtWidgets.QLineEdit.EchoMode.Password)
        self.pass_edit.setPlaceholderText(self.tr("输入项目口令"))
        self.pass_edit.returnPressed.connect(self._on_unlock)
        self.toggle_pass_btn = QtWidgets.QPushButton(self.tr("显示"))
        self.toggle_pass_btn.setCheckable(True)
        self.toggle_pass_btn.toggled.connect(self._on_toggle_pass)
        pass_row.addWidget(self.pass_edit)
        pass_row.addWidget(self.toggle_pass_btn)
        form.addRow(self.tr("项目口令:"), pass_row)

        layout.addLayout(form)

        self.remember_checkbox = QtWidgets.QCheckBox(
            self.tr("在本机记住此授权（使用系统安全凭据库保护，下次启动免输口令）")
        )
        self.remember_checkbox.setChecked(True)
        layout.addWidget(self.remember_checkbox)

        self.error_label = QtWidgets.QLabel("")
        self.error_label.setWordWrap(True)
        self.error_label.setStyleSheet("color: #dc2626;")
        self.error_label.setVisible(False)
        layout.addWidget(self.error_label)

        btn_row = QtWidgets.QHBoxLayout()
        btn_row.addStretch()
        if self._allow_cancel:
            cancel_btn = QtWidgets.QPushButton(self.tr("取消"))
            cancel_btn.clicked.connect(self.reject)
            btn_row.addWidget(cancel_btn)
        self.unlock_btn = QtWidgets.QPushButton(self.tr("验证并解锁"))
        self.unlock_btn.setDefault(True)
        self.unlock_btn.clicked.connect(self._on_unlock)
        btn_row.addWidget(self.unlock_btn)
        layout.addLayout(btn_row)

    def dragEnterEvent(self, event: QtGui.QDragEnterEvent) -> None:
        if event.mimeData().hasUrls():
            for url in event.mimeData().urls():
                if url.toLocalFile().lower().endswith(".xlic"):
                    event.acceptProposedAction()
                    return
        event.ignore()

    def dropEvent(self, event: QtGui.QDropEvent) -> None:
        for url in event.mimeData().urls():
            path = url.toLocalFile()
            if path.lower().endswith(".xlic"):
                self.xlic_edit.setText(path)
                self.pass_edit.setFocus()
                event.acceptProposedAction()
                return

    def _browse_xlic(self) -> None:
        path, _ = QtWidgets.QFileDialog.getOpenFileName(
            self,
            self.tr("选择项目授权文件"),
            "",
            self.tr("Project License (*.xlic);;All Files (*)"),
        )
        if path:
            self.xlic_edit.setText(path)
            self.pass_edit.setFocus()

    def _on_toggle_pass(self, checked: bool) -> None:
        self.pass_edit.setEchoMode(
            QtWidgets.QLineEdit.EchoMode.Normal
            if checked
            else QtWidgets.QLineEdit.EchoMode.Password
        )
        self.toggle_pass_btn.setText(self.tr("隐藏") if checked else self.tr("显示"))

    def _show_error(self, message: str) -> None:
        self.error_label.setText(message)
        self.error_label.setVisible(True)

    def _on_unlock(self) -> None:
        xlic_path = self.xlic_edit.text().strip()
        passphrase = self.pass_edit.text()

        if not xlic_path or not osp.isfile(xlic_path):
            self._show_error(self.tr("请选择有效的 .xlic 项目授权文件。"))
            return
        if not passphrase:
            self._show_error(self.tr("请输入项目口令。"))
            return

        self.error_label.setVisible(False)
        self.unlock_btn.setEnabled(False)
        QtWidgets.QApplication.setOverrideCursor(
            QtCore.Qt.CursorShape.WaitCursor
        )
        try:
            crypto = label_io.get_crypto_module()
            self.session_info = crypto.unlock_with_license(
                xlic_path,
                passphrase,
                remember=self.remember_checkbox.isChecked(),
            )
        except Exception as exc:
            wrapped = label_io._wrap_crypto_exception(exc)
            self._show_error(label_io.format_crypto_error(wrapped))
            self.pass_edit.selectAll()
            self.pass_edit.setFocus()
            return
        finally:
            QtWidgets.QApplication.restoreOverrideCursor()
            self.unlock_btn.setEnabled(True)

        self.accept()


class SealDeliveryDialog(QtWidgets.QDialog):
    """Dialog for sealing an annotated workspace directory into an irreversible delivery copy."""

    def __init__(
        self,
        parent: Optional[QtWidgets.QWidget] = None,
        initial_src_dir: str = "",
    ):
        super().__init__(parent)
        self.setWindowTitle(self.tr("打包交付（封存加密标注）"))
        self.setMinimumWidth(520)
        self._init_ui(initial_src_dir)

    def _init_ui(self, initial_src_dir: str) -> None:
        layout = QtWidgets.QVBoxLayout(self)
        layout.setSpacing(12)

        warning = QtWidgets.QLabel(
            self.tr(
                "说明：封存过程将为每份 .xenc 标注重新生成独立数据密钥并剥离本地编辑槽。\n"
                "• 输出目录中的封存副本在本地标注软件中将【无法再次打开】，仅公司统一主私钥可解密。\n"
                "• 原工作目录不会被修改，仍可继续查看和编辑。"
            )
        )
        warning.setWordWrap(True)
        warning.setStyleSheet(
            "color: #92400e; background: #fef3c7; padding: 10px; border-radius: 4px;"
        )
        layout.addWidget(warning)

        form = QtWidgets.QFormLayout()
        form.setSpacing(10)

        src_row = QtWidgets.QHBoxLayout()
        self.src_edit = QtWidgets.QLineEdit(initial_src_dir)
        src_btn = QtWidgets.QPushButton(self.tr("选择..."))
        src_btn.clicked.connect(self._browse_src)
        src_row.addWidget(self.src_edit)
        src_row.addWidget(src_btn)
        form.addRow(self.tr("源标注目录:"), src_row)

        dst_row = QtWidgets.QHBoxLayout()
        self.dst_edit = QtWidgets.QLineEdit()
        self.dst_edit.setPlaceholderText(self.tr("选择交付输出目录（须在源目录之外）"))
        dst_btn = QtWidgets.QPushButton(self.tr("选择..."))
        dst_btn.clicked.connect(self._browse_dst)
        dst_row.addWidget(self.dst_edit)
        dst_row.addWidget(dst_btn)
        form.addRow(self.tr("交付输出目录:"), dst_row)

        layout.addLayout(form)

        self.recursive_checkbox = QtWidgets.QCheckBox(self.tr("递归包含子目录"))
        self.recursive_checkbox.setChecked(True)
        layout.addWidget(self.recursive_checkbox)

        self.copy_assets_checkbox = QtWidgets.QCheckBox(
            self.tr("同时复制图像等素材文件到交付目录")
        )
        self.copy_assets_checkbox.setChecked(True)
        layout.addWidget(self.copy_assets_checkbox)

        btn_row = QtWidgets.QHBoxLayout()
        btn_row.addStretch()
        cancel_btn = QtWidgets.QPushButton(self.tr("取消"))
        cancel_btn.clicked.connect(self.reject)
        self.seal_btn = QtWidgets.QPushButton(self.tr("开始封存打包"))
        self.seal_btn.setDefault(True)
        self.seal_btn.clicked.connect(self._on_seal)
        btn_row.addWidget(cancel_btn)
        btn_row.addWidget(self.seal_btn)
        layout.addLayout(btn_row)

    def _browse_src(self) -> None:
        directory = QtWidgets.QFileDialog.getExistingDirectory(
            self, self.tr("选择源标注目录"), self.src_edit.text().strip()
        )
        if directory:
            self.src_edit.setText(directory)

    def _browse_dst(self) -> None:
        directory = QtWidgets.QFileDialog.getExistingDirectory(
            self, self.tr("选择交付输出目录"), self.dst_edit.text().strip()
        )
        if directory:
            self.dst_edit.setText(directory)

    def _on_seal(self) -> None:
        src_dir = self.src_edit.text().strip()
        dst_dir = self.dst_edit.text().strip()
        if not src_dir or not osp.isdir(src_dir):
            QtWidgets.QMessageBox.warning(
                self, self.tr("目录无效"), self.tr("请选择有效的源标注目录。")
            )
            return
        if not dst_dir:
            QtWidgets.QMessageBox.warning(
                self, self.tr("目录无效"), self.tr("请选择交付输出目录。")
            )
            return

        self.seal_btn.setEnabled(False)
        QtWidgets.QApplication.setOverrideCursor(
            QtCore.Qt.CursorShape.WaitCursor
        )
        try:
            crypto = label_io.get_crypto_module()
            stats = crypto.seal_directory(
                src_dir,
                dst_dir,
                recursive=self.recursive_checkbox.isChecked(),
                copy_assets=self.copy_assets_checkbox.isChecked(),
            )
        except Exception as exc:
            wrapped = label_io._wrap_crypto_exception(exc)
            QtWidgets.QMessageBox.critical(
                self,
                self.tr("封存失败"),
                label_io.format_crypto_error(wrapped),
            )
            return
        finally:
            QtWidgets.QApplication.restoreOverrideCursor()
            self.seal_btn.setEnabled(True)

        QtWidgets.QMessageBox.information(
            self,
            self.tr("封存完成"),
            self.tr(
                "交付包已生成至：\n%s\n\n"
                "• 新封存标注文件：%d 个\n"
                "• 跳过已封存文件：%d 个\n"
                "• 已复制素材文件：%d 个"
            )
            % (
                dst_dir,
                stats.get("sealed_files", 0),
                stats.get("skipped_already_sealed", 0),
                stats.get("copied_assets", 0),
            ),
        )
        self.accept()


def ensure_license_unlocked(
    parent: Optional[QtWidgets.QWidget] = None,
) -> Optional[Dict[str, Any]]:
    """Try automatic unlock from OS credential store, else prompt the user."""
    crypto = label_io.get_crypto_module()
    notice = ""
    try:
        info = crypto.try_auto_unlock()
        if info is not None:
            return info
    except Exception as exc:
        wrapped = label_io._wrap_crypto_exception(exc)
        notice = label_io.format_crypto_error(wrapped)

    dialog = LicenseUnlockDialog(parent=parent, notice=notice)
    if dialog.exec() == QtWidgets.QDialog.DialogCode.Accepted:
        return dialog.session_info
    return None
