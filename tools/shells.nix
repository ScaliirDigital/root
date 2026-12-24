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

  typstPackages = with pkgs; [
    typst
    typstyle
    tinymist
  ];

  webPackages = with pkgs; [
    nodejs
    bun
    deno
    biome
  ];

  # The release tool handles packages in several languages.
  releasePackages = with pkgs; [
    bun
    biome
    cargo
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

    passthru = {
      probes = [
        "cargo --version"
        "cargo fmt --version"
        "cargo clippy --version"
        "cargo llvm-cov --version"
        "rustfs --version"
      ];

      hosts = [
        "index.crates.io"
        "static.crates.io"
      ];

      prefetch = [
        "cargo fetch --locked"
      ];

      verify = {
        fix = "cargo fmt";
        format = "cargo fmt --check";
        lint = "cargo clippy --all-targets -- -D warnings";
        test = "cargo test";
      };
    };
  };

  document = shell {
    packages = devPackages ++ rustPackages ++ typstPackages ++ testPackages;
    env = rustEnv;

    passthru = {
      probes = [
        "cargo --version"
        "cargo fmt --version"
        "cargo clippy --version"
        "cargo llvm-cov --version"
        "rustfs --version"
        "typst --version"
        "typstyle --version"
        "tinymist --version"
      ];

      workdirs = ["packages/document"];
      hosts = [
        "index.crates.io"
        "static.crates.io"
      ];

      prefetch = [
        "cargo fetch --locked"
      ];

      verify = {
        fix = "cargo fmt";
        format = "cargo fmt --check";
        lint = "cargo clippy --all-targets -- -D warnings";
        test = "cargo test";
      };
    };
  };

  web = shell {
    packages = devPackages ++ webPackages;

    passthru = {
      probes = [
        "node --version"
        "bun --version"
        "deno --version"
        "biome --version"
      ];

      workdirs = ["packages/astro-bun"];
      hosts = ["registry.npmjs.org"];

      prefetch = [
        "bun install --frozen-lockfile"
      ];

      verify = {
        fix = "biome check --write";
        lint = "biome check";
        test = "bun test";
      };
    };
  };

  release = shell {
    packages = devPackages ++ releasePackages;

    passthru = {
      probes = [
        "bun --version"
        "biome --version"
        "cargo --version"
      ];

      workdirs = ["tools/release"];
      hosts = ["registry.npmjs.org"];

      prefetch = [
        "bun install --frozen-lockfile"
      ];

      verify = {
        fix = "biome check --write";
        lint = "biome check";
        test = "bun test";
      };
    };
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
    packages = devPackages ++ rustPackages ++ typstPackages ++ testPackages ++ webPackages ++ releasePackages ++ actionsPackages;
    env = rustEnv;

    shellHook = ''
      ${preCommitHooks}
      echo "Welcome to root dev shell on ${system}!"
    '';
  };
}
