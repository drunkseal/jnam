#!/bin/bash
exec aarch64-linux-gnu-gcc \
    --sysroot=/tmp/orangepi-sysroot \
    -B/tmp/orangepi-sysroot/usr/lib/aarch64-linux-gnu \
    -L/tmp/orangepi-sysroot/usr/lib/gcc/aarch64-linux-gnu/12 \
    -L/tmp/orangepi-sysroot/usr/lib/aarch64-linux-gnu \
    -L/tmp/orangepi-sysroot/lib/aarch64-linux-gnu \
    -Wl,-rpath-link=/tmp/orangepi-sysroot/usr/lib/gcc/aarch64-linux-gnu/12 \
    -Wl,-rpath-link=/tmp/orangepi-sysroot/usr/lib/aarch64-linux-gnu \
    -Wl,-rpath-link=/tmp/orangepi-sysroot/lib/aarch64-linux-gnu \
    "$@"
