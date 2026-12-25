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
      pixbufLoaders = with pkgs; runCommand "anulus-pixbuf-loaders.cache" { } ''
        # librsvg's cache already includes the default GdkPixbuf loaders.
        cat ${lib.getLib librsvg}/${gdk-pixbuf.binaryDir}/loaders.cache \
          ${webp-pixbuf-loader}/${gdk-pixbuf.binaryDir}/webp-loaders.cache > "$out"
      '';
      package = name: binary: extra: pkgs.rustPlatform.buildRustPackage ({
        pname = name;
        version = "0.4.0";
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" name ];
        cargoTestFlags = [ "-p" name ];
      } // extra // {
        meta = {
          license = pkgs.lib.licenses.agpl3Only;
          platforms = [ system ];
          mainProgram = binary;
        } // (extra.meta or {});
      });
    in {
      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          rustc cargo clippy rustfmt pkg-config python3 ruby zsh git
          xvfb xvfb-run xdotool imagemagick dbus
        ];
        buildInputs = desktop;
        shellHook = ''
          export XDG_DATA_DIRS="${dataDirs}:''${XDG_DATA_DIRS:-/usr/share}"
          export ANULUS_TEST_DATA_DIRS="${dataDirs}"
          export FONTCONFIG_FILE="${fontsConf}"
          export GDK_PIXBUF_MODULE_FILE="${pixbufLoaders}"
        '';
      };
      packages.${system} = rec {
        anulus-cli = package "anulus-cli" "anulus" {
          nativeCheckInputs = with pkgs; [ python3 git ];
          postInstall = ''
            mkdir -p "$out/share/anulus"
            cp -r workflow/skills workflow/roles "$out/share/anulus/"
            install -Dm644 workflow/manifest.yaml "$out/share/anulus/manifest.yaml"
            install -Dm644 workflow/protocol.md "$out/share/anulus/protocol.md"
          '';
        };
        anulus-gtk = package "anulus-gtk" "anulus-gtk" {
          meta.priority = 6;
          nativeBuildInputs = with pkgs; [ pkg-config wrapGAppsHook4 makeShellWrapper ];
          buildInputs = desktop;
          nativeCheckInputs = with pkgs; [ xvfb xvfb-run dbus git python3 ];
          env.GDK_PIXBUF_MODULE_FILE = "${pixbufLoaders}";
          dontWrapGApps = true;
          preCheck = ''
            export ANULUS_TEST_DATA_DIRS="${dataDirs}"
            export FONTCONFIG_FILE="${fontsConf}"
          '';
          checkPhase = ''
            runHook preCheck
            bash ./tools/test-linux.sh --exec cargo test --release --target ${pkgs.stdenv.hostPlatform.rust.rustcTargetSpec} --offline --locked -p anulus-gtk
            runHook postCheck
          '';
          preFixup = ''
            gappsWrapperArgs+=(
              --set-default ANULUS_CLI "${anulus-cli}/bin/anulus"
              --set-default ANULUS_SKILLS "$out/share/anulus/skills"
              --suffix PATH : "${pkgs.lib.makeBinPath [ pkgs.git ]}"
              --run 'if [ -z "''${FONTCONFIG_FILE:-}" ] && [ ! -e /etc/fonts/fonts.conf ]; then export FONTCONFIG_FILE="${fontsConf}" ANULUS_FALLBACK_FONTCONFIG=1; fi'
            )
          '';
          postInstall = ''
            mkdir -p "$out/share/anulus"
            cp -r workflow/skills workflow/roles "$out/share/anulus/"
            install -Dm644 workflow/manifest.yaml "$out/share/anulus/manifest.yaml"
            install -Dm644 workflow/protocol.md "$out/share/anulus/protocol.md"
            install -Dm644 data/icons/hicolor/scalable/apps/io.github.groundgrounder.Anulus.svg \
              "$out/share/icons/hicolor/scalable/apps/io.github.groundgrounder.Anulus.svg"
            install -Dm644 data/io.github.groundgrounder.Anulus.desktop \
              "$out/share/applications/io.github.groundgrounder.Anulus.desktop"
          '';
          postFixup = ''
            wrapProgramShell "$out/bin/anulus-gtk" "''${gappsWrapperArgs[@]}"
          '';
        };
        default = anulus-gtk;
      };
    };
}
