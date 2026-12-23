{
  lib,
  rustPlatform,
  appimageTools,
  buildFHSEnv,
  gamescope,
  glib-networking,
  gtk3,
  libsoup_3,
  makeWrapper,
  mangohud,
  pkg-config,
  umu-launcher,
  webkitgtk_4_1,
  wrapGAppsHook3,
  writeShellScript,
}:

let
  root = ../..;
  cargo = lib.importTOML (root + "/Cargo.toml");

  # Native games and comet come as programs for ordinary distributions. They
  # run in here, with the folders and libraries they expect.
  fhs = buildFHSEnv (
    appimageTools.defaultFhsEnvArgs
    // {
      name = "gogtty-fhs";
      targetPkgs = pkgs: appimageTools.defaultFhsEnvArgs.targetPkgs pkgs ++ [ pkgs.mangohud ];
      # Older games are 32-bit programs.
      multiArch = true;
      runScript = writeShellScript "gogtty-fhs-run" ''exec "$@"'';
    }
  );
in
rustPlatform.buildRustPackage {
  pname = "gogtty";
  inherit (cargo.workspace.package) version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/crates")
      (root + "/assets")
    ];
  };
  cargoLock.lockFile = root + "/Cargo.lock";

  nativeBuildInputs = [
    makeWrapper
    pkg-config
    wrapGAppsHook3
  ];
  buildInputs = [
    glib-networking
    gtk3
    libsoup_3
    webkitgtk_4_1
  ];

  # Two builds, so that the terminal program does not link GTK.
  buildPhase = ''
    runHook preBuild
    # nixpkgs asks for the libraries of the system. The ones that belong to the
    # crates are the ones that were tested.
    unset AWS_LC_SYS_USE_SYSTEM LIBSQLITE3_SYS_USE_PKG_CONFIG
    cargo build --offline --release -p gog-tui --bin gogtty
    cargo build --offline --release -p gog-run --features browser --bin gogtty-browser
    runHook postBuild
  '';

  checkPhase = ''
    runHook preCheck
    unset AWS_LC_SYS_USE_SYSTEM LIBSQLITE3_SYS_USE_PKG_CONFIG
    cargo test --offline --release --workspace --lib
    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall
    install -Dm755 -t $out/bin target/release/gogtty target/release/gogtty-browser
    install -Dm644 -t $out/share/applications assets/gogtty.desktop
    install -Dm644 -t $out/share/icons/hicolor/scalable/apps assets/gogtty.svg
    runHook postInstall
  '';

  # Games inherit the environment of gogtty, so only the browser gets the one
  # for GTK. Programs of the system win over the ones added here.
  dontWrapGApps = true;
  postFixup = ''
    wrapProgram $out/bin/gogtty-browser "''${gappsWrapperArgs[@]}"
    wrapProgram $out/bin/gogtty \
      --set GOGTTY_FHS ${lib.getExe' fhs "gogtty-fhs"} \
      --suffix PATH : ${
        lib.makeBinPath [
          gamescope
          mangohud
          umu-launcher
        ]
      }
  '';

  meta = {
    description = "Unofficial GOG client for the terminal, on any desktop or a bare Linux console";
    homepage = cargo.workspace.package.repository;
    license = lib.licenses.gpl3Plus;
    mainProgram = "gogtty";
    platforms = [ "x86_64-linux" ];
  };
}
