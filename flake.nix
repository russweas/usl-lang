# Generated from flake.usl by USL — edit flake.usl instead
{
  description = "USL (Russell's Universal Specification Language) — emitted from flake.usl";
  inputs = {
    nixpkgs = {
      url = "github:NixOS/nixpkgs/nixos-unstable";
    };
  };
  outputs = { self, nixpkgs }:
  let
    for_each = nixpkgs: f:
    let
      default_systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
    in
    nixpkgs.lib.genAttrs default_systems (system: f nixpkgs.legacyPackages.${system});
    pname = "usl";
    version = "0.1.0";
  in
  {
    apps = for_each nixpkgs (pkgs: let
      sys = pkgs.stdenv.hostPlatform.system;
    in
    {
      default = {
        type = "app";
        program = "${self.packages.${sys}.usl}/bin/${pname}";
      };
    });
    devShells = for_each nixpkgs (pkgs: {
      default = pkgs.mkShell {
        packages = [ pkgs.cargo pkgs.rustc pkgs.rustfmt pkgs.clippy ];
      };
    });
    packages = for_each nixpkgs (pkgs: let
      pkg = pkgs.rustPlatform.buildRustPackage {
        pname = pname;
        version = version;
        src = self;
        cargoLock = {
          lockFile = ./Cargo.lock;
        };
      };
    in
    {
      usl = pkg;
      default = pkg;
    });
  };
}
