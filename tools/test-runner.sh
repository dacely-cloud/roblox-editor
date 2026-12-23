#!/bin/sh
# Cargo starts every program through this on Linux (.cargo/config.toml).
# Tests and examples get software drawing, and so does everything they start:
# the drivers of real graphics cards are not even loaded, because somebody
# else may be working on the cards. RUSTUDIO_TEST_GPU=1 leaves the choice to
# the machine. Programs run with `cargo run` are started unchanged.
case "$1" in
*/deps/* | */examples/* | */rustdoctest*)
    if [ "${RUSTUDIO_TEST_GPU:-}" != 1 ]; then
        # (without a software driver: none, and the tests say so)
        vulkan=/nonexistent/no-software-vulkan-driver.json
        for f in /usr/share/vulkan/icd.d/lvp_icd*.json /etc/vulkan/icd.d/lvp_icd*.json; do
            [ -e "$f" ] && vulkan=$f && break
        done
        egl=/nonexistent/no-mesa-egl.json
        for f in /usr/share/glvnd/egl_vendor.d/*mesa*.json /etc/glvnd/egl_vendor.d/*mesa*.json; do
            [ -e "$f" ] && egl=$f && break
        done
        export VK_DRIVER_FILES="$vulkan" VK_ICD_FILENAMES="$vulkan" VK_ADD_DRIVER_FILES=
        export __EGL_VENDOR_LIBRARY_FILENAMES="$egl" __GLX_VENDOR_LIBRARY_NAME=mesa LIBGL_ALWAYS_SOFTWARE=1
        export CUDA_VISIBLE_DEVICES= RUSTUDIO_SOFTWARE_GPU=1
    fi
    ;;
esac
exec "$@"
