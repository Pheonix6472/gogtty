#!/usr/bin/env python3
"""Presses Super+Q on the X server in DISPLAY, for tests on a private Xwayland.

Xwayland ignores the modifiers of simulated keys, so Super is set through XKB.
Refuses to run on a server with a window manager, which would be a desktop.
"""
import ctypes as c
import sys
import time

x = c.CDLL("libX11.so.6")
t = c.CDLL("libXtst.so.6")
x.XOpenDisplay.restype = c.c_void_p
d = c.c_void_p(x.XOpenDisplay(None))
if not d:
    sys.exit("no X server")
x.XGetSelectionOwner.restype = c.c_ulong
if x.XGetSelectionOwner(d, x.XInternAtom(d, b"WM_S0", 0)):
    sys.exit("this server has a window manager")
CORE, MOD4 = 0x100, 64
q = x.XKeysymToKeycode(d, c.c_ulong(0x71))
x.XkbLockModifiers(d, CORE, MOD4, MOD4)
for down in (1, 0):
    t.XTestFakeKeyEvent(d, q, down, c.c_ulong(0))
    x.XSync(d, 0)
    time.sleep(0.03)
x.XkbLockModifiers(d, CORE, MOD4, 0)
x.XSync(d, 0)
