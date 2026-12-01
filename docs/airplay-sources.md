# AirPlay receiver sources

Window Island invokes UxPlay as a separate program. The MIT license of Window Island applies to its original code. The receiver and the runtime DLLs are provided under their respective licenses.

The Window Island 0.2.0 installer includes the backend from AirBridge for Windows v0.3.0, plus the GStreamer level plugin listed below. The AirBridge UI and Chromecast components are excluded.

- [UxPlay 1.74 source archive from this release](https://github.com/Mintflavored/window-island/releases/download/v0.2.0/UxPlay-1.74-source.zip)
- [UxPlay source revision](https://github.com/FDH2/UxPlay/tree/4e95a9ec013c52d8555d88dbc55abe346e94d56e)
- [AirBridge backend build workflow](https://github.com/hull-cai/AirBridge-Windows/blob/v0.3.0/.github/workflows/release.yml)
- [AirBridge backend packaging script](https://github.com/hull-cai/AirBridge-Windows/blob/v0.3.0/packaging/bundle-uxplay.ps1)
- [AirBridge build log](https://github.com/hull-cai/AirBridge-Windows/actions/runs/39158368703)
- [Bundled runtime license texts](https://github.com/Mintflavored/window-island/blob/v0.2.0/packaging/airplay-runtime-notices.txt)

The MSYS2 package versions below come from the AirBridge build log. Each distributed DLL and GStreamer helper was checked byte-for-byte against the corresponding UCRT64 binary package. The optional GStreamer level plugin is from the explicitly listed 1.28.9 package. MSYS2 source archives include the packaging recipe and patches for their version.

## MSYS2 source archives

| UCRT64 package | Version | Source |
| --- | --- | --- |
| aom | 3.15.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-aom-3.15.2-1.src.tar.zst) |
| brotli | 1.2.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-brotli-1.2.0-1.src.tar.zst) |
| bzip2 | 1.0.8-4 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-bzip2-1.0.8-4.src.tar.zst) |
| cairo | 1.18.6-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-cairo-1.18.6-2.src.tar.zst) |
| dav1d | 1.5.4-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-dav1d-1.5.4-1.src.tar.zst) |
| expat | 2.9.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-expat-2.9.0-1.src.tar.zst) |
| ffmpeg | 9.0.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-ffmpeg-9.0.2-1.src.tar.zst) |
| fontconfig | 2.18.3-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-fontconfig-2.18.3-1.src.tar.zst) |
| freetype | 2.15.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-freetype-2.15.0-1.src.tar.zst) |
| fribidi | 1.0.17-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-fribidi-1.0.17-1.src.tar.zst) |
| gdk-pixbuf2 | 2.44.8-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gdk-pixbuf2-2.44.8-1.src.tar.zst) |
| gettext-runtime | 1.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gettext-1.0-1.src.tar.zst) |
| ggml | 0.27.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-ggml-0.27.0-1.src.tar.zst) |
| glib2 | 2.90.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-glib2-2.90.1-1.src.tar.zst) |
| gmp | 6.3.0-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gmp-6.3.0-2.src.tar.zst) |
| gnutls | 3.8.13-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gnutls-3.8.13-3.src.tar.zst) |
| graphite2 | 1.3.15-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-graphite2-1.3.15-1.src.tar.zst) |
| gsm | 1.0.24-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gsm-1.0.24-1.src.tar.zst) |
| gst-libav | 1.28.8-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-libav-1.28.8-1.src.tar.zst) |
| gst-plugins-bad | 1.28.8-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-plugins-bad-1.28.8-2.src.tar.zst) |
| gst-plugins-bad-libs | 1.28.8-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-plugins-bad-1.28.8-2.src.tar.zst) |
| gst-plugins-base | 1.28.8-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-plugins-base-1.28.8-1.src.tar.zst) |
| gst-plugins-good | 1.28.8-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-plugins-good-1.28.8-1.src.tar.zst) |
| gst-plugins-good | 1.28.9-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gst-plugins-good-1.28.9-1.src.tar.zst) |
| gstreamer | 1.28.8-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gstreamer-1.28.8-1.src.tar.zst) |
| harfbuzz | 14.6.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-harfbuzz-14.6.0-1.src.tar.zst) |
| highway | 1.4.0-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-highway-1.4.0-3.src.tar.zst) |
| jbigkit | 2.1-6 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-jbigkit-2.1-6.src.tar.zst) |
| lame | 3.100-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-lame-3.100-3.src.tar.zst) |
| lcms2 | 2.19.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-lcms2-2.19.1-1.src.tar.zst) |
| lerc | 4.1.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-lerc-4.1.1-1.src.tar.zst) |
| libass | 0.17.5-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libass-0.17.5-1.src.tar.zst) |
| libbluray | 1.5.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libbluray-1.5.0-1.src.tar.zst) |
| libdatrie | 0.2.14-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libdatrie-0.2.14-1.src.tar.zst) |
| libdeflate | 1.26-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libdeflate-1.26-1.src.tar.zst) |
| libdovi | 3.4.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libdovi-3.4.0-1.src.tar.zst) |
| libffi | 3.8.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libffi-3.8.0-1.src.tar.zst) |
| libgcc | 16.2.0-6 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gcc-16.2.0-6.src.tar.zst) |
| libgme | 0.6.5-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libgme-0.6.5-2.src.tar.zst) |
| libgomp | 16.2.0-6 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gcc-16.2.0-6.src.tar.zst) |
| libiconv | 1.19-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libiconv-1.19-1.src.tar.zst) |
| libidn2 | 2.3.8-4 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libidn2-2.3.8-4.src.tar.zst) |
| libjpeg-turbo | 3.2.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libjpeg-turbo-3.2.0-1.src.tar.zst) |
| libjxl | 0.12.0-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libjxl-0.12.0-2.src.tar.zst) |
| liblc3 | 1.1.3-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-liblc3-1.1.3-1.src.tar.zst) |
| libmodplug | 0.8.9.0-5 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libmodplug-0.8.9.0-5.src.tar.zst) |
| libnice | 0.1.24-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libnice-0.1.24-1.src.tar.zst) |
| libogg | 1.3.6-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libogg-1.3.6-1.src.tar.zst) |
| libplacebo | 7.360.1-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libplacebo-7.360.1-2.src.tar.zst) |
| libplist | 2.7.0-4 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libplist-2.7.0-4.src.tar.zst) |
| libpng | 1.6.59-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libpng-1.6.59-1.src.tar.zst) |
| libpsl | 0.21.5-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libpsl-0.21.5-3.src.tar.zst) |
| librsvg | 2.63.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-librsvg-2.63.2-1.src.tar.zst) |
| libsoup3 | 3.8.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libsoup3-3.8.0-1.src.tar.zst) |
| libsoxr | 0.1.3-6 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libsoxr-0.1.3-6.src.tar.zst) |
| libssh | 0.12.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libssh-0.12.2-1.src.tar.zst) |
| libstdc++ | 16.2.0-6 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-gcc-16.2.0-6.src.tar.zst) |
| libtasn1 | 4.21.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libtasn1-4.21.0-1.src.tar.zst) |
| libthai | 0.1.30-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libthai-0.1.30-1.src.tar.zst) |
| libtheora | 1.2.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libtheora-1.2.0-1.src.tar.zst) |
| libtiff | 4.7.2-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libtiff-4.7.2-2.src.tar.zst) |
| libunibreak | 7.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libunibreak-7.0-1.src.tar.zst) |
| libunistring | 1.4.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libunistring-1.4.2-1.src.tar.zst) |
| libva | 2.24.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libva-2.24.1-1.src.tar.zst) |
| libvorbis | 1.3.7-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libvorbis-1.3.7-3.src.tar.zst) |
| libvpl | 2.17.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libvpl-2.17.0-1.src.tar.zst) |
| libvpx | 1.17.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libvpx-1.17.0-1.src.tar.zst) |
| libwebp | 1.6.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libwebp-1.6.0-1.src.tar.zst) |
| libwinpthread | 14.0.0.r495.g63ebe6cdb-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-winpthreads-14.0.0.r495.g63ebe6cdb-1.src.tar.zst) |
| libx264 | 0.165.r3222.b35605a-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-x264-0.165.r3222.b35605a-3.src.tar.zst) |
| libxml2 | 2.15.4-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-libxml2-2.15.4-2.src.tar.zst) |
| nettle | 4.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-nettle-4.0-1.src.tar.zst) |
| nghttp2 | 1.70.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-nghttp2-1.70.0-1.src.tar.zst) |
| opencore-amr | 0.1.6-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-opencore-amr-0.1.6-1.src.tar.zst) |
| openh264 | 2.6.0-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-openh264-2.6.0-2.src.tar.zst) |
| openjpeg2 | 2.5.4-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-openjpeg2-2.5.4-2.src.tar.zst) |
| openssl | 3.6.5-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-openssl-3.6.5-1.src.tar.zst) |
| opus | 1.6.1-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-opus-1.6.1-2.src.tar.zst) |
| orc | 0.4.44-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-orc-0.4.44-1.src.tar.zst) |
| p11-kit | 0.26.5-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-p11-kit-0.26.5-1.src.tar.zst) |
| pango | 1.58.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-pango-1.58.2-1.src.tar.zst) |
| pcre2 | 10.49-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-pcre2-10.49-1.src.tar.zst) |
| pixman | 0.46.4-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-pixman-0.46.4-3.src.tar.zst) |
| rav1e | 0.8.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-rav1e-0.8.1-1.src.tar.zst) |
| rtmpdump | 2.6-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-rtmpdump-2.6-2.src.tar.zst) |
| shaderc | 2026.4-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-shaderc-2026.4-1.src.tar.zst) |
| speex | 1.2.1-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-speex-1.2.1-1.src.tar.zst) |
| spirv-cross | 1~1.4.363.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-spirv-cross-1~1.4.363.0-1.src.tar.zst) |
| sqlite3 | 3.54.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-sqlite3-3.54.0-1.src.tar.zst) |
| srt | 1.5.7-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-srt-1.5.7-1.src.tar.zst) |
| svt-av1 | 4.2.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-svt-av1-4.2.0-1.src.tar.zst) |
| vid.stab | 1.1.2-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-vid.stab-1.1.2-1.src.tar.zst) |
| vulkan-loader | 1~1.4.363.0-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-vulkan-loader-1~1.4.363.0-1.src.tar.zst) |
| whisper.cpp | 1~1.9.5.r2.g0c7be6963-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-whisper.cpp-1~1.9.5.r2.g0c7be6963-1.src.tar.zst) |
| x265 | 4.3-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-x265-4.3-1.src.tar.zst) |
| xvidcore | 1.3.7-5 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-xvidcore-1.3.7-5.src.tar.zst) |
| xz | 5.8.4-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-xz-5.8.4-1.src.tar.zst) |
| zimg | 3.0.6-3 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-zimg-3.0.6-3.src.tar.zst) |
| zlib | 1.3.2-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-zlib-1.3.2-2.src.tar.zst) |
| zstd | 1.5.7-2 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-zstd-1.5.7-2.src.tar.zst) |
| zvbi | 0.2.45-1 | [Source archive](https://repo.msys2.org/mingw/sources/mingw-w64-zvbi-0.2.45-1.src.tar.zst) |
