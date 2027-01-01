{
  description = "Low-latency Wayland screen-to-keyboard RGB synchronization for ASUS Aura laptops";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      supportedSystems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    in {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "aero-sync";
            version = "2.0.1";
            src = self;

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = with pkgs; [
              pkg-config
              wayland-scanner
            ];

            buildInputs = with pkgs; [
              glib
              gst_all_1.gstreamer
              gst_all_1.gst-plugins-base
              gst_all_1.gst-plugins-good
              pipewire
              wayland
              wayland-protocols
              mesa
              libdrm
              libGL
              libglvnd
            ];

            postInstall = ''
              install -Dm644 aero-sync.service $out/lib/systemd/user/aero-sync.service
              install -Dm644 contrib/99-aero-sync-leds.rules $out/share/doc/aero-sync/99-aero-sync-leds.rules
              install -Dm644 README.md $out/share/doc/aero-sync/README.md
              install -Dm644 LICENSE $out/share/licenses/aero-sync/LICENSE
            '';

            meta = with pkgs.lib; {
              description = "Low-latency Wayland screen-to-keyboard RGB synchronization for ASUS Aura laptops";
              homepage = "https://github.com/sathwik4444/aerosync";
              license = licenses.mit;
              platforms = platforms.linux;
              mainProgram = "aero-sync";
            };
          };
        });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/aero-sync";
        };
      });

      devShells = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.default ];
            packages = with pkgs; [ rustc cargo clippy rustfmt ];
          };
        });
    };
}
