{
  description = "Squirrel NSH - Surge-style desktop client for ShadowQUIC";

  inputs = {
    nixpkgs.url = "nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        isLinux = pkgs.stdenv.hostPlatform.isLinux;
        runtimeLibs = pkgs.lib.optionals isLinux (with pkgs; [
          gtk4
          glib
          pango
          cairo
          gdk-pixbuf
          graphene
          harfbuzz
          luajit
          vulkan-loader
          wayland
          libxkbcommon
          libx11
        ]);
      in
      {
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            pkg-config
            cmake
            clang
          ];
          buildInputs = runtimeLibs ++ pkgs.lib.optionals isLinux (with pkgs; [
            xvfb-run
            gsettings-desktop-schemas
          ]);
          shellHook = pkgs.lib.optionalString isLinux ''
            export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath runtimeLibs}:''${LD_LIBRARY_PATH:-}"
            export XDG_DATA_DIRS="${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk4}/share/gsettings-schemas/${pkgs.gtk4.name}:''${XDG_DATA_DIRS:-}"
          '';
        };
      });
}
