"""One self-contained, full-screen Qt workspace. Escape aborts without sending OS input."""

import math
import subprocess
import time

from federated_screen_probe import require
from PySide6.QtCore import Qt
from PySide6.QtGui import QFont, QImage, QPixmap, QShortcut, QTextCursor
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication, QLabel, QMdiArea, QPlainTextEdit


class Workspace:
    def __init__(self):
        self.app = QApplication([])
        require(len(self.app.screens()) == 1, "single_display_required")
        self.area = QMdiArea()
        self.area.setWindowTitle("Somewhere display test • Esc stops")
        self.area.setStyleSheet(
            "QMdiArea { background: #101927; }"
            "QPlainTextEdit { background: #142031; color: #b6e4f0; padding: 18px; }"
            "QLabel { color: white; background: #244060; padding: 12px; }"
        )
        self.area.setWindowFlag(Qt.WindowType.FramelessWindowHint)
        self.aborted = False
        self.escape = QShortcut("Escape", self.area)
        self.escape.activated.connect(self.abort)
        self.editor = QPlainTextEdit()
        self.editor.setFont(QFont("Monospace", 15))
        self.editor.setPlainText(
            "\n".join(
                f"def frame_{i:04d}(capture, deadline):\n"
                f"    return capture.latest(before=deadline - {i % 31})\n"
                for i in range(1500)
            )
        )
        self.window = self.area.addSubWindow(self.editor)
        self.window.setWindowTitle("frame_queue.py")
        self.badge = QLabel(
            "Somewhere   /   Preparing display test   •   Esc stops", self.area
        )
        self.badge.adjustSize()
        self.pointer = QLabel("➤", self.area)
        self.pointer.setStyleSheet(
            "background:transparent; color:#ffb034; font-size:42px;"
        )
        self.pointer.adjustSize()
        self.pointer.hide()
        self.movie = QLabel(self.area)
        self.movie.setStyleSheet("background:black; padding:0;")
        self.movie.setScaledContents(True)
        self.movie.hide()
        self.area.showFullScreen()
        self.pump(0.45)
        self.window.setGeometry(
            50, 80, self.area.width() - 100, self.area.height() - 130
        )
        self.window.show()
        self.badge.move(50, 16)
        self.badge.raise_()
        self.pump(0.15)
        self.refresh = self.area.screen().refreshRate()

    def abort(self):
        self.aborted = True

    def pump(self, seconds=0):
        end = time.monotonic() + seconds
        while True:
            self.app.processEvents()
            if time.monotonic() >= end:
                return
            time.sleep(0.001)

    def check(self):
        require(not self.aborted, "escape")
        require(
            self.area.isVisible()
            and self.area.isFullScreen()
            and self.area.isActiveWindow(),
            "host_workspace_not_active",
        )

    def phase(self, name, rate, seconds, mark, watch_viewer):
        self.check()
        self.badge.setText(
            f"Somewhere   /   {name}   •   {rate} Hz requested   •   Esc stops"
        )
        self.badge.adjustSize()
        self.badge.raise_()
        self.pointer.setVisible(name == "cursor")
        self.pointer.raise_()
        self.editor.moveCursor(QTextCursor.MoveOperation.Start)
        video = None
        if name == "video":
            # Generate every picture in memory. Never open a screen recording device.
            video = subprocess.Popen(
                [
                    "ffmpeg",
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    f"testsrc2=size=1280x720:rate={rate}",
                    "-threads",
                    "1",
                    "-pix_fmt",
                    "rgb24",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
            )
            self.movie.setGeometry(self.area.rect())
            self.movie.show()
            self.movie.raise_()
        try:
            self.pump(0.15)
            self.check()
            mark()
            start = time.monotonic()
            changes = 0
            next_tick = 0
            while (elapsed := time.monotonic() - start) < seconds:
                self.pump()
                self.check()
                watch_viewer()
                tick = int(elapsed * rate)
                if tick < next_tick:
                    time.sleep(0.001)
                    continue
                next_tick = tick + 1
                t = elapsed * math.tau
                if name == "scroll":
                    bar = self.editor.verticalScrollBar()
                    bar.setValue(int(280 * elapsed) + 1)
                    require(bar.value() > 0, "scroll_did_not_advance")
                elif name == "typing":
                    # QTest delivers key events to this widget alone, never global focus.
                    text = "queue.push(frame_id, deadline)\n"
                    before = self.editor.document().characterCount()
                    char = text[changes % len(text)]
                    if char == "\n":
                        QTest.keyClick(self.editor, Qt.Key.Key_Return)
                    else:
                        QTest.keyClicks(self.editor, char)
                    require(
                        self.editor.document().characterCount() > before,
                        "typing_failed",
                    )
                elif name == "cursor":
                    self.pointer.move(
                        int(self.area.width() * (0.45 + 0.35 * math.sin(t))),
                        int(self.area.height() * (0.46 + 0.3 * math.sin(t * 1.5))),
                    )
                elif name == "move_resize":
                    self.window.setGeometry(
                        int(self.area.width() * (0.14 + 0.09 * math.sin(t))),
                        95 + int(35 * math.cos(t)),
                        int(self.area.width() * (0.66 + 0.08 * math.cos(t))),
                        int(self.area.height() * (0.7 + 0.05 * math.sin(t))),
                    )
                else:
                    pixels = video.stdout.read(1280 * 720 * 3)
                    require(len(pixels) == 1280 * 720 * 3, "video_failed")
                    image = QImage(pixels, 1280, 720, QImage.Format.Format_RGB888)
                    self.movie.setPixmap(QPixmap.fromImage(image))
                changes += 1
            mark()
            return {
                "changes": changes,
                "duration_ms": round((time.monotonic() - start) * 1000, 1),
            }
        finally:
            if video:
                video.terminate()
                video.stdout.close()
                video.wait(timeout=3)
                self.movie.hide()
