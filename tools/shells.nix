{
  pkgs,
  system,
  preCommitHooks,
}: let
  devPackages = with pkgs; [
    git
    gh
    prek
    ripgrep
    tokei
  ];

  rustPackages = with pkgs; [
    cargo
    rustc
    rustfmt
    clippy
    cargo-llvm-cov
  ];

  # Services and tools the test suites need.
  testPackages = with pkgs; [
    curl
    rustfs
  ];

  webPackages = with pkgs; [
    nodejs
    bun
    deno
    biome
  ];

  actionsPackages = with pkgs; [
    actionlint
    shellcheck
    zizmor
  ];

  # cargo-llvm-cov needs llvm-cov and llvm-profdata matching rustc's LLVM.
  rustEnv = {
    LLVM_COV = "${pkgs.rustc.llvmPackages.llvm}/bin/llvm-cov";
    LLVM_PROFDATA = "${pkgs.rustc.llvmPackages.llvm}/bin/llvm-profdata";
  };

  # Builds a dev shell that consuming flakes can extend via .override,
  # e.g. to add packages, attach their own passthru or install their own
  # hook config.
  shell = attrs:
    pkgs.lib.makeOverridable ({
      extraPackages ? [],
      passthru ? {},
      shellHook ? attrs.shellHook or preCommitHooks,
    }:
      pkgs.mkShell (attrs
        // {
          packages = attrs.packages ++ extraPackages;
          passthru = (attrs.passthru or {}) // passthru;
          inherit shellHook;
        })) {};
in {
  rust = shell {
    packages = devPackages ++ rustPackages ++ testPackages;
    env = rustEnv;
    passthru.probes = [
      "cargo --version"
      "cargo fmt --version"
      "cargo clippy --version"
      "cargo llvm-cov --version"
      "rustfs --version"
    ];
    # Routine checks for packages built in this shell, run from the package
    # directory. A package may replace any kind with its own passthru.verify.
    passthru.verify = {
      fix = "cargo fmt";
      format = "cargo fmt --check";
      lint = "cargo clippy --all-targets -- -D warnings";
      test = "cargo test";
    };
  };

  web = shell {
    packages = devPackages ++ webPackages;
    passthru.probes = [
      "node --version"
      "bun --version"
      "deno --version"
      "biome --version"
    ];
  };

  actions = shell {
    packages = devPackages ++ actionsPackages;
    passthru.probes = [
      "actionlint --version"
      "shellcheck --version"
      "zizmor --version"
    ];
  };

  default = shell {
    packages = devPackages ++ rustPackages ++ testPackages ++ webPackages ++ actionsPackages;
    env = rustEnv;

    shellHook = ''
      ${preCommitHooks}
      echo "Welcome to root dev shell on ${system}!"
    '';
  };
}
