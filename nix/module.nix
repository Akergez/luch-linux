{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.luch;

  # security.wrappers puts a copy with the capability in this folder at boot.
  kmsWrapper = "/run/wrappers/bin/luch-kms";
in {
  options.services.luch = {
    enable = lib.mkEnableOption "Luch (screen mirroring to Luch receivers and TVs)";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix {};
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "The Luch package to use.";
    };

    fastMode = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Give `luch-kms` `CAP_SYS_ADMIN` through {option}`security.wrappers`, so the fast mode can read the
        framebuffer. Without it the portal modes still work.
      '';
    };

    receive.enable = lib.mkEnableOption "the Luch receiver (show another device's screen on this computer)";

    autostart = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Start `luchd` (and `luch-recv`, when enabled) at graphical login. With `false` they stay available for manual
        start, but are not started automatically.
      '';
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Open the ports Luch's sender, receiver and cast server listen on.";
    };

    wifiDirect = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Install the D-Bus policy that lets the `wheel` group use wpa_supplicant's Wi-Fi Direct API, which Luch
        uses for Miracast TVs (docs/wifi-direct.md).
      '';
    };

    uinput = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Install the udev rule and load the module that give the person at the seat `/dev/uinput`: a receiver's pen
        (pressure, tilt) and gamepads need it. Without it luchd keeps the portal, where a pen is a mouse.
      '';
    };

    users = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [];
      example = ["alice"];
      description = "Users to add to the `video` and `render` groups, for KMS and VA-API access.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [cfg.package];
    environment.pathsToLink = [
      "/share/gnome-shell/extensions"
      "/share/plasma/plasmoids"
      "/share/nautilus-python/extensions"
      "/share/kio/servicemenus"
    ];

    services.avahi.enable = lib.mkDefault true;
    services.avahi.openFirewall = lib.mkDefault true;
    services.avahi.settings.publish = {
      "disable-publishing" = lib.mkDefault false;
      "disable-user-service-publishing" = lib.mkDefault false;
      "publish-addresses" = lib.mkDefault true;
    };

    networking.firewall = lib.mkIf cfg.openFirewall {
      allowedTCPPortRanges = [
        {
          from = 47800;
          to = 47803;
        }
        {
          from = 47810;
          to = 47810;
        }
      ];
      allowedUDPPortRanges = [
        {
          from = 47802;
          to = 47803;
        }
      ];
    };

    security.wrappers.luch-kms = lib.mkIf cfg.fastMode {
      source = "${cfg.package}/bin/luch-kms";
      capabilities = "cap_sys_admin+ep";
      owner = "root";
      group = "root";
    };

    systemd.user.services.luchd = {
      description = "Luch sender daemon (screen mirroring to Luch receivers)";
      wantedBy = lib.optional cfg.autostart "graphical-session.target";
      partOf = ["graphical-session.target"];
      after = ["graphical-session.target"];
      restartTriggers = [cfg.package];
      environment =
        {
          # luchd is a package in the Nix store, not a release install.sh put into the home folder: it must not
          # download and install a new release of its own.
          LUCH_UPDATE_CHECK = "off";
        }
        // lib.optionalAttrs cfg.fastMode {
          LUCH_KMS = kmsWrapper;
        };
      serviceConfig = {
        Type = "dbus";
        BusName = "dev.luch.Luch1";
        ExecStart = "${cfg.package}/bin/luchd";
        Restart = "on-failure";
        RestartSec = 3;
      };
    };

    systemd.user.services.luch-recv = lib.mkIf cfg.receive.enable {
      description = "Luch receiver (shows other devices' screens and plays their sound)";
      wantedBy = lib.optional cfg.autostart "graphical-session.target";
      partOf = ["graphical-session.target"];
      after = ["graphical-session.target"];
      restartTriggers = [cfg.package];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/luch-recv";
        Restart = "on-failure";
        RestartSec = 3;
      };
    };

    boot.kernelModules = lib.mkIf cfg.uinput ["uinput"];
    services.udev.extraRules = lib.mkIf cfg.uinput ''
      # Luch: the pen and gamepads of a receiver (luchd uinput devices) for the person at the seat.
      KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"
    '';

    services.dbus.packages = lib.optional cfg.wifiDirect cfg.package;

    users.users = lib.genAttrs cfg.users (_: {
      extraGroups = [
        "video"
        "render"
      ];
    });
  };
}
