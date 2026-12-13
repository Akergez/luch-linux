{
  lib,
  rustPlatform,
  pkg-config,
  makeWrapper,
  gnumake,
  # Native libraries the C parts (luchd/src/enc.c, luch-kms/src/kms.c) link against.
  ffmpeg,
  libva,
  libdrm,
  libGL,
  gst_all_1,
  pipewire,
  glib,
  fontconfig,
  # luch-gui's window (eframe/winit) and luchd's X11 capture load these at run time.
  libX11,
  libXcursor,
  libXi,
  libXrandr,
  libxkbcommon,
  wayland,
}: let
  version = (lib.importTOML ../luchd/Cargo.toml).package.version;

  gstreamer = gst_all_1.gstreamer;
  gst-plugins-base = gst_all_1.gst-plugins-base;
  gst-plugins-good = gst_all_1.gst-plugins-good;
  gst-plugins-bad = gst_all_1.gst-plugins-bad;
  gst-plugins-ugly = gst_all_1.gst-plugins-ugly;
  gst-libav = gst_all_1.gst-libav;

  # GStreamer loads its plugins by file name from these folders. gstreamer is one of the few packages whose default
  # output is "bin", so every folder is named by its output explicitly.
  gstPluginPath = lib.concatStringsSep ":" [
    "${gstreamer.out}/lib/gstreamer-1.0"
    "${gst-plugins-base}/lib/gstreamer-1.0"
    "${gst-plugins-good}/lib/gstreamer-1.0"
    "${gst-plugins-bad}/lib/gstreamer-1.0"
    "${gst-plugins-ugly}/lib/gstreamer-1.0"
    "${gst-libav}/lib/gstreamer-1.0"
    "${pipewire}/lib/gstreamer-1.0"
  ];
  gstPluginScanner = "${gstreamer.out}/libexec/gstreamer-1.0/gst-plugin-scanner";

  # Libraries luch-gui (winit/glutin) and luchd load with dlopen rather than link: RPATH cannot find them for a
  # dlopen. Everything else is linked and patched normally.
  dlopenLibs = [
    libGL
    libX11
    libXcursor
    libXi
    libXrandr
    libxkbcommon
    wayland
    fontconfig
  ];
  ldPath = lib.makeLibraryPath dlopenLibs;
in
  rustPlatform.buildRustPackage {
    pname = "luch";
    inherit version;

    # target/, .git and .jj are not sources; everything else (the workspace crates, contrib/, packaging/,
    # browser-extension/, assets/) is installed or needed by the build.
    src = lib.cleanSourceWith {
      src = ../.;
      filter = path: _type: let
        base = baseNameOf (toString path);
      in
        !(builtins.elem base [
          ".git"
          ".jj"
          ".direnv"
          ".github"
          ".forgejo"
          "target"
          "result"
          # Documentation and the Nix files themselves are not part of the build: editing them must not rebuild Rust.
          "docs"
          "nix"
          "flake.nix"
          "flake.lock"
        ]);
    };

    cargoLock.lockFile = ../Cargo.lock;
    cargoBuildFlags = ["--workspace"];

    # The tests of luchd, luch-recv and luch-gui need a running compositor, a GPU, a sound card and a real receiver.
    doCheck = false;

    nativeBuildInputs = [
      pkg-config
      makeWrapper
      gnumake
    ];

    buildInputs = [
      ffmpeg
      libva
      libdrm
      libGL
      gstreamer
      gst-plugins-base
      glib
      fontconfig
      libX11
      libXcursor
      libXi
      libXrandr
      libxkbcommon
      wayland
    ];

    # luchd finds share/luch/integrations beside its own binary ($out/bin/../share), the same layout install.sh makes.
    postInstall = ''
      make install-gnome-extension PREFIX=$out
      make install-plasmoid PREFIX=$out
      make install-nautilus PREFIX=$out
      make install-dolphin PREFIX=$out
      make install-integrations PREFIX=$out

      install -Dm644 contrib/dev.luch.Luch.desktop $out/share/applications/dev.luch.Luch.desktop
      for f in contrib/file-managers/applications/*.desktop; do
        install -Dm644 "$f" "$out/share/applications/$(basename "$f")"
      done
      install -Dm644 assets/luch.svg $out/share/icons/hicolor/scalable/apps/luch.svg

      # The window is started over D-Bus by the tray icon; D-Bus wants the full path.
      install -Dm644 contrib/dev.luch.Luch.service $out/share/dbus-1/services/dev.luch.Luch.service
      sed -i "s|^Exec=luch-gui$|Exec=$out/bin/luch-gui|" $out/share/dbus-1/services/dev.luch.Luch.service

      # A receiver's pen and gamepads (nix/module.nix installs the same rule system-wide).
      install -Dm644 contrib/udev/60-luch-uinput.rules $out/lib/udev/rules.d/60-luch-uinput.rules
      install -Dm644 contrib/udev/luch-uinput.conf $out/lib/modules-load.d/luch-uinput.conf

      # Wi-Fi Direct over wpa_supplicant's D-Bus API (docs/wifi-direct.md).
      install -Dm644 packaging/wifi-direct/zz-dev.luch.wpa-supplicant.conf \
        $out/share/dbus-1/system.d/zz-dev.luch.wpa-supplicant.conf

      # The browser extension's files, for the person to load in the browser (install.sh keeps them the same way).
      mkdir -p $out/share/luch
      cp -r browser-extension $out/share/luch/browser-extension

      # Units for a plain `nix profile install`; the NixOS module writes its own under /etc/systemd/user.
      mkdir -p $out/share/systemd/user
      for u in luchd.service luch-recv.service; do
        sed "s|%h/.cargo/bin/|$out/bin/|" contrib/$u > $out/share/systemd/user/$u
      done
    '';

    # luch-kms stays a plain binary: a file capability (CAP_SYS_ADMIN) is put on a copy of it, not on a wrapper script
    # (see security.wrappers in nix/module.nix).
    postFixup = ''
      for b in luchd luchctl luch-recv luch-gui; do
        wrapProgram $out/bin/$b \
          --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : "${gstPluginPath}" \
          --set GST_PLUGIN_SCANNER_1_0 "${gstPluginScanner}" \
          --prefix LD_LIBRARY_PATH : "${ldPath}" \
          --prefix PATH : "${placeholder "out"}/bin"
      done
    '';

    passthru = {
      inherit gstPluginPath gstPluginScanner ldPath;
    };

    meta = {
      description = "Show a computer's screen on a TV, projector or phone (sender)";
      homepage = "https://github.com/Luch-stream/luch-linux";
      license = lib.licenses.gpl3Plus;
      mainProgram = "luch-gui";
      platforms = lib.platforms.linux;
    };
  }
