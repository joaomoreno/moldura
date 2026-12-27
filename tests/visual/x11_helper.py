#!/usr/bin/env python3
"""Minimal X11 + XTest input helper for Xvfb visual tests (no xdotool needed)."""

import ctypes
import os
import sys
import time

libx11 = ctypes.CDLL("libX11.so.6")
libxtst = ctypes.CDLL("libXtst.so.6")

libx11.XOpenDisplay.argtypes = [ctypes.c_char_p]
libx11.XOpenDisplay.restype = ctypes.c_void_p
libx11.XCloseDisplay.argtypes = [ctypes.c_void_p]
libx11.XFlush.argtypes = [ctypes.c_void_p]
libx11.XStringToKeysym.argtypes = [ctypes.c_char_p]
libx11.XStringToKeysym.restype = ctypes.c_ulong
libx11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
libx11.XKeysymToKeycode.restype = ctypes.c_uint

libxtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
libxtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
libxtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]


def open_display():
    disp_name = os.environ.get("DISPLAY", ":99").encode("utf-8")
    dpy = libx11.XOpenDisplay(disp_name)
    if not dpy:
        raise RuntimeError(f"Failed to open X display {disp_name.decode()}")
    return dpy


def send_key(dpy, keysym_name: str):
    keysym = libx11.XStringToKeysym(keysym_name.encode("utf-8"))
    if not keysym:
        raise ValueError(f"Unknown keysym: {keysym_name}")
    keycode = libx11.XKeysymToKeycode(dpy, keysym)
    if not keycode:
        raise ValueError(f"No keycode for keysym: {keysym_name}")
    libxtst.XTestFakeKeyEvent(dpy, keycode, 1, 0)
    libx11.XFlush(dpy)
    time.sleep(0.05)
    libxtst.XTestFakeKeyEvent(dpy, keycode, 0, 0)
    libx11.XFlush(dpy)


def send_tap(dpy, x: int, y: int, hold_secs: float = 0.05):
    libxtst.XTestFakeMotionEvent(dpy, -1, x, y, 0)
    libx11.XFlush(dpy)
    time.sleep(0.02)
    libxtst.XTestFakeButtonEvent(dpy, 1, 1, 0)
    libx11.XFlush(dpy)
    time.sleep(hold_secs)
    libxtst.XTestFakeButtonEvent(dpy, 1, 0, 0)
    libx11.XFlush(dpy)


def send_swipe(
    dpy, x1: int, y1: int, x2: int, y2: int, steps: int = 12, step_secs: float = 0.015
):
    libxtst.XTestFakeMotionEvent(dpy, -1, x1, y1, 0)
    libx11.XFlush(dpy)
    time.sleep(0.02)
    libxtst.XTestFakeButtonEvent(dpy, 1, 1, 0)
    libx11.XFlush(dpy)
    for i in range(1, steps + 1):
        nx = int(x1 + (x2 - x1) * i / steps)
        ny = int(y1 + (y2 - y1) * i / steps)
        libxtst.XTestFakeMotionEvent(dpy, -1, nx, ny, 0)
        libx11.XFlush(dpy)
        time.sleep(step_secs)
    libxtst.XTestFakeButtonEvent(dpy, 1, 0, 0)
    libx11.XFlush(dpy)


def main():
    if len(sys.argv) < 2:
        print("Usage: x11_helper.py <key|tap|swipe> ...", file=sys.stderr)
        sys.exit(2)
    dpy = open_display()
    try:
        cmd = sys.argv[1]
        if cmd == "key":
            send_key(dpy, sys.argv[2])
        elif cmd == "tap":
            hold_secs = int(sys.argv[4]) / 1000.0 if len(sys.argv) > 4 else 0.05
            send_tap(dpy, int(sys.argv[2]), int(sys.argv[3]), hold_secs)
        elif cmd == "swipe":
            steps = int(sys.argv[6]) if len(sys.argv) > 6 else 12
            step_secs = int(sys.argv[7]) / 1000.0 if len(sys.argv) > 7 else 0.015
            send_swipe(
                dpy,
                int(sys.argv[2]),
                int(sys.argv[3]),
                int(sys.argv[4]),
                int(sys.argv[5]),
                steps,
                step_secs,
            )
        else:
            raise ValueError(f"Unknown command: {cmd}")
    finally:
        libx11.XCloseDisplay(dpy)


if __name__ == "__main__":
    main()
