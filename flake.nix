{
  description = "Anulus Linux development shell and packages";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      fonts = with pkgs; [ noto-fonts noto-fonts-cjk-sans ];
      fontsConf = pkgs.makeFontsConf { fontDirectories = fonts; };
      desktop = with pkgs; [
        gtk4 libadwaita pango cairo fontconfig glib librsvg
        gsettings-desktop-schemas adwaita-icon-theme hicolor-icon-theme
      ] ++ fonts;
      dataDirs = with pkgs;
        "${gsettings-desktop-schemas}/share/gsettings-schemas/${gsettings-desktop-schemas.name}:${gtk4}/share/gsettings-schemas/${gtk4.name}:${adwaita-icon-theme}/share:${hicolor-icon-theme}/share";
      package = name: binary: extra: pkgs.rustPlatform.buildRustPackage ({
        pname = name;
        version = "0.1.0";
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" name ];
        cargoTestFlags = [ "-p" name ];
        meta = {
          license = pkgs.lib.licenses.agpl3Only;
          platforms = [ system ];
          mainProgram = binary;
        };
      } // extra);
    in {
      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          rustc cargo clippy rustfmt pkg-config python3 git
          xvfb xvfb-run xdotool imagemagick dbus
        ];
        buildInputs = desktop;
        shellHook = ''
          export XDG_DATA_DIRS="${dataDirs}:''${XDG_DATA_DIRS:-/usr/share}"
          export ANULUS_TEST_DATA_DIRS="${dataDirs}"
          export FONTCONFIG_FILE="${fontsConf}"
        '';
      };
      packages.${system} = rec {
        anulus-cli = package "anulus-cli" "anulus" {
          nativeCheckInputs = with pkgs; [ python3 git ];
        };
        anulus-gtk = package "anulus-gtk" "anulus-gtk" {
          nativeBuildInputs = with pkgs; [ pkg-config wrapGAppsHook4 ];
          buildInputs = desktop;
          nativeCheckInputs = with pkgs; [ xvfb xvfb-run dbus git ];
          preCheck = ''
            export ANULUS_TEST_DATA_DIRS="${dataDirs}"
            export FONTCONFIG_FILE="${fontsConf}"
          '';
          checkPhase = ''
            runHook preCheck
            bash ./tools/test-linux.sh --exec cargo test --offline --locked -p anulus-gtk
            runHook postCheck
          '';
          gappsWrapperArgs = [
            "--set-default" "FONTCONFIG_FILE" "${fontsConf}"
            "--set-default" "ANULUS_CLI" "${anulus-cli}/bin/anulus"
            "--set-default" "ANULUS_SKILLS" "${placeholder "out"}/share/anulus/skills"
            "--suffix" "PATH" ":" "${pkgs.lib.makeBinPath [ pkgs.git ]}"
          ];
          postInstall = ''
            mkdir -p "$out/share/anulus"
            cp -r workflow/skills "$out/share/anulus/"
            install -Dm644 data/icons/hicolor/scalable/apps/io.github.groundgrounder.Anulus.svg \
              "$out/share/icons/hicolor/scalable/apps/io.github.groundgrounder.Anulus.svg"
            install -Dm644 data/io.github.groundgrounder.Anulus.desktop \
              "$out/share/applications/io.github.groundgrounder.Anulus.desktop"
          '';
        };
        default = anulus-gtk;
      };
    };
}
