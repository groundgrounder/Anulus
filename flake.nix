{
  description = "Anulus Linux development shell";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { nixpkgs, ... }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
    in
    {
      devShells.x86_64-linux.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          rustc
          cargo
          clippy
          rustfmt
          pkg-config
          python3
          xvfb
          xvfb-run
        ];
        buildInputs = with pkgs; [
          gtk4
          libadwaita
          vte-gtk4
        ];
      };
    };
}
