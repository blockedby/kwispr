#!/usr/bin/env bash
pacman -Syu --noconfirm --needed \
    base-devel \
    cmake \
    ninja \
    extra-cmake-modules \
    qt6-base \
    qt6-tools \
    kcoreaddons \
    kdbusaddons \
    kglobalaccel \
    kconfig \
    kconfigwidgets \
    knotifications \
    kstatusnotifieritem \
    kwidgetsaddons \
    ki18n \
    desktop-file-utils \
    python \
    git
