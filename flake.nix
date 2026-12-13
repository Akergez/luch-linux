{
  description = "Luch for Linux: screen mirroring to Luch receivers, TVs, projectors and phones";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    devenv = {
      url = "github:cachix/devenv";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  nixConfig = {
    extra-substituters = ["https://devenv.cachix.org"];
    extra-trusted-public-keys = ["devenv.cachix.org-1:w1cLUi8dv3hnoSPGAuibQv+f9TZLr6cv/Hm9XgU50cw="];
  };

  outputs = {
    self,
    nixpkgs,
    devenv,
    ...
  } @ inputs: let
    systems = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    luchFor = pkgs: pkgs.callPackage ./nix/package.nix {};
  in {
    packages = forAllSystems (pkgs: {
      default = luchFor pkgs;
      luch = luchFor pkgs;
    });

    devShells = forAllSystems (pkgs: {
      default = devenv.lib.mkShell {
        inherit inputs pkgs;
        modules = [./devenv.nix];
      };
    });

    nixosModules = {
      default = import ./nix/module.nix;
      luch = import ./nix/module.nix;
    };

    checks = forAllSystems (pkgs: {
      luch = luchFor pkgs;
    });

    formatter = forAllSystems (pkgs: pkgs.alejandra);
  };
}
