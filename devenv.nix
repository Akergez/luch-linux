{pkgs, ...}: let
  luch = pkgs.callPackage ./nix/package.nix {};
in {
  languages.rust = {
    enable = true;
    channel = "stable";
    version = "latest";
    components = [
      "rustc"
      "cargo"
      "rustfmt"
      "clippy"
      "rust-analyzer"
      "rust-src"
    ];
  };

  # The same build and native inputs the packaged sender uses: pkg-config, FFmpeg, VA-API, GStreamer,
  # the X11/Wayland libraries luch-gui and luchd load at run time.
  inputsFrom = [luch];

  enterShell = ''
    export GST_PLUGIN_SYSTEM_PATH_1_0="${luch.gstPluginPath}''${GST_PLUGIN_SYSTEM_PATH_1_0:+:$GST_PLUGIN_SYSTEM_PATH_1_0}"
    export GST_PLUGIN_SCANNER_1_0="${luch.gstPluginScanner}"
    export LD_LIBRARY_PATH="${luch.ldPath}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  '';
}
