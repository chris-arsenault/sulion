# Runtime base. Must be glibc-based so binaries built on GitHub's
# ubuntu-latest run without musl rebuilds. Rocky 10 carries glibc
# 2.39, matching current Ubuntu-built artifacts.
FROM docker.io/rockylinux/rockylinux:10

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

ARG DUCKDB_VERSION=1.5.2
ARG CARGO_XWIN_VERSION=0.22.0
ARG WASM_RUST_TOOLCHAIN=nightly-2026-11-14
ARG EMSDK_VERSION=6.0.10
ARG WASM_BINDGEN_VERSION=0.2.130

# Base shell + dev workbench tools. The PTYs that the backend forks
# inherit this image's filesystem, so every tool the user needs in
# their Claude sessions has to be available here.
RUN dnf install -y --setopt=install_weak_deps=False dnf-plugins-core epel-release \
  && dnf config-manager --set-enabled crb \
  && dnf install -y --setopt=install_weak_deps=False \
    ca-certificates \
    curl \
    wget \
    bash \
    sudo \
    git \
    git-lfs \
    awscli2 \
    openssh-clients \
    openssl \
    dumb-init \
    vim-enhanced \
    nano \
    less \
    jq \
    ripgrep \
    fd-find \
    ffmpeg-free \
    python3 \
    python3-pip \
    python3-devel \
    gnupg2 \
    postgresql \
    procps-ng \
    findutils \
    which \
    tar \
    gzip \
    xz \
    unzip \
    libgomp \
    socat \
    iproute \
    wireguard-tools \
  && dnf clean all \
  && rm -rf /var/cache/dnf \
  && ln -sf /usr/bin/python3.12 /usr/local/bin/python3 \
  && ln -sf /usr/bin/python3.12 /usr/local/bin/python

# Rocky maintains the CA bundle under /etc/pki, while Nix and other
# cross-distribution tools also probe Debian's conventional bundle path.
RUN install -d -m 0755 /etc/ssl/certs \
  && ln -sfn /etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem \
    /etc/ssl/certs/ca-certificates.crt \
  && test -s /etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem \
  && test -s /etc/ssl/certs/ca-certificates.crt

# Brokered mode uses the constrained runner service. Direct mode uses the
# dedicated host's Docker socket. Install only the CLI and Compose plugin.
RUN dnf config-manager --add-repo https://download.docker.com/linux/centos/docker-ce.repo \
  && dnf install -y --setopt=install_weak_deps=False \
    docker-ce-cli \
    docker-buildx-plugin \
    docker-compose-plugin \
  && dnf clean all \
  && rm -rf /var/cache/dnf

# Python helpers used from PTYs. Keep these system-installed so agents
# can import them immediately from the default shell without creating a
# virtualenv first.
RUN /usr/local/bin/python3 -m pip install --no-cache-dir \
  --upgrade pip setuptools wheel \
  && /usr/local/bin/python3 -m pip install --no-cache-dir \
  click \
  "duckdb==${DUCKDB_VERSION}" \
  Pillow \
  "rembg[cpu]"

# uv is the preferred Python project/environment tool in PTYs. Install
# the standalone binary globally rather than relying on pyenv or a
# repo-local bootstrap.
RUN curl -LsSf https://astral.sh/uv/install.sh \
    | env UV_INSTALL_DIR=/usr/local/bin INSTALLER_NO_MODIFY_PATH=1 sh \
  && chmod 0755 /usr/local/bin/uv /usr/local/bin/uvx

# Some distros expose fd as fdfind to avoid a name collision; expose
# the expected `fd` binary too when needed.
RUN if command -v fdfind >/dev/null 2>&1 && ! command -v fd >/dev/null 2>&1; then \
      ln -s /usr/bin/fdfind /usr/local/bin/fd; \
    fi

# Node 24 LTS from NodeSource; distro Node channels lag behind modern
# npm tooling used by the agent CLIs, and the Ableton Extensions SDK
# pins Node 24.16.0.
RUN curl -fsSL https://rpm.nodesource.com/setup_24.x | bash - \
  && dnf install -y --setopt=install_weak_deps=False nodejs \
  && dnf clean all \
  && rm -rf /var/cache/dnf

# pnpm via corepack (bundled with Node 24). The frontend Makefile
# targets invoke `pnpm exec …` directly, so pnpm has to be on PATH
# inside every PTY.
RUN corepack enable \
  && corepack prepare pnpm@9 --activate

# Rust stable toolchain — backend Makefile targets (`cargo check/test/
# clippy/fmt`) assume cargo is on PATH, and PTY sessions doing backend
# work inherit this image. Installed system-wide under /usr/local so
# every user sees it; minimal profile + clippy + rustfmt covers the
# `make lint-rust / test-rust` surface. Name the explicit host-triple
# toolchain: some environments end up with a broken named
# `1.xx.x-<triple>` toolchain while the healthy `stable-<triple>`
# install still works. RUSTUP_TOOLCHAIN holds stable while the layers
# below build; the Ohm layer then switches the shell default.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    RUSTUP_TOOLCHAIN=stable-x86_64-unknown-linux-gnu \
    PATH=/usr/local/cargo/bin:$PATH
RUN dnf groupinstall -y "Development Tools" \
  && dnf install -y --setopt=install_weak_deps=False \
      gcc gcc-c++ binutils make cmake ninja-build \
      openssl-devel \
      pkgconf-pkg-config \
  && dnf clean all \
  && rm -rf /var/cache/dnf \
  && curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
       | sh -s -- -y --default-toolchain stable --profile minimal \
  && rustup toolchain install stable-x86_64-unknown-linux-gnu --profile minimal \
  && rustup component add --toolchain stable-x86_64-unknown-linux-gnu clippy rustfmt rust-analyzer \
  && rustup target add --toolchain stable-x86_64-unknown-linux-gnu \
       x86_64-pc-windows-msvc \
       aarch64-pc-windows-msvc \
  && rustup toolchain install "${WASM_RUST_TOOLCHAIN}" --profile minimal --component rust-src \
  && rustup default stable-x86_64-unknown-linux-gnu \
  && cargo install --locked cargo-xwin --version "${CARGO_XWIN_VERSION}" \
  # a+rwX so non-root PTY users can populate the registry / target
  # caches under /usr/local/cargo. The installer writes everything
  # root-owned; matching the official rust image's "shared toolchain"
  # convention. Without this, `make ci` inside a dev PTY fails on
  # the first crate fetch with "Permission denied".
  && chmod -R a+rwX /usr/local/rustup /usr/local/cargo \
  # Login shells source /etc/profile, which resets PATH and drops
  # /usr/local/cargo/bin. Symlink the rustup proxies into
  # /usr/local/bin so cargo/rustc/clippy/rustfmt stay reachable from
  # the default shell regardless of how PATH is initialised.
  && find /usr/local/cargo/bin -maxdepth 1 -type f -exec ln -sf {} /usr/local/bin/ \;

# Ohm (github.com/astral-experiments/ohm), an experimental Rust toolchain
# fork built for fast incremental local builds, is the shell default:
# RUSTUP_TOOLCHAIN=ohm sends every plain cargo, rustc, rustfmt, and clippy
# through it, so agents get it without `+ohm`. Stable stays installed beside
# it: bin/cargo falls back to stable for targets Ohm ships no standard library
# for (the Windows MSVC targets above), bin/rust-analyzer runs stable's
# component, and `cargo +stable-x86_64-unknown-linux-gnu` still selects it.
# CI and release binaries build on GitHub runners, never here, so Ohm only
# reaches local iteration. The versioned installer embeds the archive
# checksum and registers both `ohm` and the exact version with rustup.
ARG OHM_VERSION=ohm-1.99.0-33
RUN curl --proto '=https' --tlsv1.2 -LsSf "https://labs.astral.sh/ohm/releases/${OHM_VERSION}/install.sh" \
     | env OHM_INSTALL_DIR="/usr/local/ohm/${OHM_VERSION}" sh \
  && chmod -R a+rX /usr/local/ohm \
  && RUSTUP_TOOLCHAIN=ohm rustc --version | grep -F "(${OHM_VERSION})"
ENV RUSTUP_TOOLCHAIN=ohm

# Use a complete SDK so emcc, LLVM and Binaryen come from the same release.
# Vellum & Vector uses these versions for its threaded browser engine.
ENV PATH=/opt/emsdk:/opt/emsdk/upstream/emscripten:$PATH
RUN mkdir -p /opt/emsdk \
  && curl -fsSL "https://github.com/emscripten-core/emsdk/archive/refs/tags/${EMSDK_VERSION}.tar.gz" \
    | tar -xz --strip-components=1 -C /opt/emsdk \
  && emsdk install "${EMSDK_VERSION}" \
  && emsdk activate "${EMSDK_VERSION}" \
  && mkdir -p /opt/emsdk/upstream/emscripten/cache \
  && chmod -R a+rwX /opt/emsdk/upstream/emscripten/cache \
  && printf '%s\n' 'export PATH="/opt/emsdk:/opt/emsdk/upstream/emscripten:$PATH"' > /etc/profile.d/emsdk.sh \
  && emcc --version | grep -F " ${EMSDK_VERSION} " \
  && package="wasm-bindgen-${WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl" \
  && curl -fsSL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${WASM_BINDGEN_VERSION}/${package}.tar.gz" \
    | tar -xz --strip-components=1 -C /usr/local/bin \
      "${package}/wasm-bindgen" "${package}/wasm-bindgen-test-runner" "${package}/wasm2es6js" \
  && wasm-bindgen --version | grep -Fx "wasm-bindgen ${WASM_BINDGEN_VERSION}"

# .NET SDKs for C# builds in PTYs. Some repos in the shared workspace
# still target .NET 8 while others pin .NET 10 via global.json and
# test projects. Use dotnet-install.sh so both SDKs are present
# side-by-side independent of distro package channels. A /usr/bin/dotnet
# symlink keeps it on PATH for every user. Opt out of Microsoft's
# telemetry by default for a dev image.
ENV DOTNET_ROOT=/usr/share/dotnet \
    DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_NOLOGO=1
RUN dnf install -y --setopt=install_weak_deps=False \
      libicu-devel \
  && dnf clean all \
  && rm -rf /var/cache/dnf \
  && curl -fsSL https://dot.net/v1/dotnet-install.sh -o /tmp/dotnet-install.sh \
  && chmod +x /tmp/dotnet-install.sh \
  && /tmp/dotnet-install.sh --channel 8.0 --install-dir "${DOTNET_ROOT}" \
  && /tmp/dotnet-install.sh --version 10.0.100 --install-dir "${DOTNET_ROOT}" \
  && rm -f /tmp/dotnet-install.sh \
  && ln -s "${DOTNET_ROOT}/dotnet" /usr/local/bin/dotnet

# Terraform CLI for repo-local infrastructure work inside PTYs. The
# platform integration docs require terraform in the project tree, and
# login shells already include /usr/local/bin on PATH, so install the
# standalone binary there rather than depending on distro packaging.
ARG TERRAFORM_VERSION=1.15.2
RUN arch="$(uname -m)" \
  && case "${arch}" in \
       x86_64) tf_arch=amd64 ;; \
       aarch64) tf_arch=arm64 ;; \
       *) echo "unsupported terraform arch: ${arch}" >&2; exit 1 ;; \
     esac \
  && curl -fsSL "https://releases.hashicorp.com/terraform/${TERRAFORM_VERSION}/terraform_${TERRAFORM_VERSION}_linux_${tf_arch}.zip" \
       -o /tmp/terraform.zip \
  && unzip -q /tmp/terraform.zip -d /usr/local/bin \
  && rm -f /tmp/terraform.zip \
  && chmod 0755 /usr/local/bin/terraform

# kubectl for read-only inspection of the ahara-nas K3s cluster from PTYs
# (paired with the node-delivered KUBECONFIG=/run/sulion/kubeconfig).
ARG KUBECTL_VERSION=v1.35.10
RUN arch="$(uname -m)" \
  && case "${arch}" in \
       x86_64) \
         k8s_arch=amd64 \
         k8s_sha=c49a28f1f4efc4d475ed05f47f2ce8e563bf7bef69ed77fe1b924ea6d83b6327 ;; \
       aarch64) \
         k8s_arch=arm64 \
         k8s_sha=283f1be6a46b3695b625e25030106b8ffe18bd0d3a900f5b65c259ca407f04f5 ;; \
       *) echo "unsupported kubectl arch: ${arch}" >&2; exit 1 ;; \
     esac \
  && curl -fsSL "https://dl.k8s.io/release/${KUBECTL_VERSION}/bin/linux/${k8s_arch}/kubectl" \
       -o /tmp/kubectl \
  && printf '%s  %s\n' "${k8s_sha}" /tmp/kubectl | sha256sum --check \
  && install -m 0755 /tmp/kubectl /usr/local/bin/kubectl \
  && rm -f /tmp/kubectl

# DuckDB for local data inspection from PTYs. Install both the Python
# binding above and the standalone CLI here so `python3 -c 'import
# duckdb'` and `duckdb <db>` work without a project virtualenv.
RUN arch="$(uname -m)" \
  && case "${arch}" in \
       x86_64) duckdb_arch=amd64 ;; \
       aarch64) duckdb_arch=arm64 ;; \
       *) echo "unsupported duckdb arch: ${arch}" >&2; exit 1 ;; \
     esac \
  && mkdir -p /tmp/duckdb \
  && curl -fsSL "https://github.com/duckdb/duckdb/releases/download/v${DUCKDB_VERSION}/duckdb_cli-linux-${duckdb_arch}.zip" \
       -o /tmp/duckdb.zip \
  && unzip -q /tmp/duckdb.zip -d /tmp/duckdb \
  && install -m 0755 /tmp/duckdb/duckdb /usr/local/bin/duckdb \
  && rm -rf /tmp/duckdb /tmp/duckdb.zip

# GitHub CLI from the official RPM repo.
RUN dnf config-manager --add-repo https://cli.github.com/packages/rpm/gh-cli.repo \
  && dnf install -y --setopt=install_weak_deps=False gh \
  && dnf clean all \
  && rm -rf /var/cache/dnf

# Ruby via RVM for PTYs working on Ruby projects. Installed multi-user under
# /usr/local/rvm so the toolchain is shared; the `sulion` user joins the `rvm`
# group below so it can install gems/rubies and `rvm use` other versions
# (RVM's shell integration loads from /etc/profile.d/rvm.sh in login shells).
# The default ruby/gem/bundle wrappers are symlinked into /usr/local/bin so
# they stay on PATH even when /etc/profile resets it, matching the cargo and
# dotnet handling above. Build deps for compiling Ruby from source are
# installed explicitly ("Development Tools" + openssl-devel already came in
# with the Rust block).
ARG RUBY_VERSION=3.4.4
RUN dnf install -y --setopt=install_weak_deps=False \
      readline-devel \
      zlib-devel \
      libyaml-devel \
      libffi-devel \
      gdbm-devel \
      ncurses-devel \
      bzip2 \
  && dnf clean all \
  && rm -rf /var/cache/dnf \
  && curl -sSL https://rvm.io/mpapis.asc | gpg2 --import - \
  && curl -sSL https://rvm.io/pkuczynski.asc | gpg2 --import - \
  && curl -sSL https://get.rvm.io | bash -s stable \
  && source /etc/profile.d/rvm.sh \
  && rvm install "${RUBY_VERSION}" \
  && rvm --default use "${RUBY_VERSION}" \
  && rvm cleanup all \
  && for w in ruby gem bundle bundler irb rake; do \
       ln -sf "/usr/local/rvm/wrappers/default/$w" "/usr/local/bin/$w"; \
     done \
  && chmod -R g+rwX /usr/local/rvm

# Codex and the TypeScript tooling stay in the root-owned npm tree so a
# fresh PTY can `codex login` without any bootstrap. Codex upgrades itself
# under ~/.codex/packages and links the result into ~/.local/bin, which is
# ahead of the system paths, so the image copy only serves the first run.
RUN npm install -g @openai/codex typescript typescript-language-server

# Claude Code is deliberately absent from the image's PATH. Its updater only
# works for the native layout — a versioned binary under
# ~/.local/share/claude/versions with ~/.local/bin/claude pointing at it —
# and only when the running user owns those paths. A root-owned npm copy can
# never upgrade itself from a PTY, and a native copy baked into the image
# would be discarded on the next image roll. The image therefore carries one
# native binary as a seed under /opt/sulion/seed; the entrypoint links it
# into the persistent home on first start, and from then on Claude's own
# updater owns the versions directory. Run from /tmp: the installer scans
# its working directory, and from `/` that scan hangs.
RUN cd /tmp \
  && curl -fsSL https://claude.ai/install.sh -o /tmp/claude-install.sh \
  && bash /tmp/claude-install.sh latest </dev/null \
  && rm -f /tmp/claude-install.sh \
  && install -d -m 0755 /opt/sulion/seed/claude \
  && mv /root/.local/share/claude/versions /opt/sulion/seed/claude/versions \
  && chmod -R a+rX /opt/sulion/seed \
  && rm -rf /root/.local/bin/claude /root/.local/share/claude /root/.local/state/claude \
       /root/.claude /root/.claude.json \
  && seed="$(find /opt/sulion/seed/claude/versions -mindepth 1 -maxdepth 1 -type f | head -n 1)" \
  && test -n "${seed}" \
  && "${seed}" --version

# Seed the native Antigravity CLI so it can update in the persistent home.
RUN agy_release=1.5.25-4542227695927296 \
  && case "$(uname -m)" in \
       x86_64) \
         agy_archive=linux-x64/cli_linux_x64.tar.gz \
         agy_sha=b14aeb6be86ba4111ed327e18c6b7b624bb17d34dbf9d72b9e3abb77af7caf1108a45fe6f480764f1e95adeb684bc4112642bc0ce4d5a7637a6eef74edf85e0a ;; \
       aarch64) \
         agy_archive=linux-arm/cli_linux_arm64.tar.gz \
         agy_sha=dc0b974affde9623b159eec34d72fd48f0d220538a7fa60c68ff78615e65b732a3e02069f0c46c3c7d25493a19f9a6da6fe60dd71d35dc3eb1dc5718b747d446 ;; \
       *) exit 1 ;; \
     esac \
  && curl -fsSL "https://storage.googleapis.com/antigravity-public/antigravity-cli/${agy_release}/${agy_archive}" -o /tmp/agy.tar.gz \
  && printf '%s  %s\n' "${agy_sha}" /tmp/agy.tar.gz | sha512sum --check \
  && tar -xzf /tmp/agy.tar.gz -C /tmp antigravity \
  && install -D -m 0755 /tmp/antigravity /opt/sulion/seed/agy \
  && rm /tmp/antigravity /tmp/agy.tar.gz \
  && /opt/sulion/seed/agy --version

# 7321 is a deliberately unusual UID/GID to avoid colliding with the
# ~1000 range that most consumer apps claim. Must match the ownership of the
# bind-mounted home dataset. One identity everywhere: the account is named
# `sulion` in the image, on the dedicated host, and in every mounted path —
# no per-role aliasing, because dual naming has produced real bugs.
ARG DEV_UID=7321
ARG DEV_GID=7321
RUN groupadd --gid ${DEV_GID} sulion \
  && useradd --uid ${DEV_UID} --gid ${DEV_GID} --shell /bin/bash --home-dir /home/sulion sulion \
  && usermod -aG rvm sulion \
  && mkdir -p /home/sulion \
  && mkdir -p /run/sulion /opt/sulion/hooks /opt/sulion/bin /opt/sulion/docs \
  && echo 'sulion ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/sulion \
  && chmod 0440 /etc/sudoers.d/sulion \
  && chown -R sulion:sulion /home/sulion /run/sulion

# Nix, so the flake and NixOS modules under nix/ can be checked from a PTY
# directly. `make validate-nix` already covers them, but it does so by building
# nix/Dockerfile.check, which pulls a nixos/nix image and re-copies the tree on
# every run — too slow to reach for while editing. A local `nix-instantiate
# --parse` answers in milliseconds, so the fast check exists alongside the
# thorough one rather than replacing it: validate-nix still runs `flake check`
# and stays the gate.
#
# Single-user install: the daemon needs systemd, which these containers do not
# run. `build-users-group` must be emptied in /etc/nix/nix.conf *before* the
# installer runs, or it fails looking for the `nixbld` group it did not create.
#
# The store is chowned to `sulion` rather than made world-writable like
# /usr/local/cargo, because nix chmods /nix/var/nix/profiles/per-user on every
# invocation and chmod requires ownership — a+rwX is not enough and the command
# fails for a non-root user. That is also why this block sits after the account
# exists. Root still reaches the store by being root.
#
# Symlinked into /usr/local/bin for the same reason cargo is: login shells
# source /etc/profile, which resets PATH and would drop the profile's bin. Each
# name is linked separately because the nix binary dispatches on argv[0].
RUN mkdir -m 0755 /nix \
  && mkdir -p /etc/nix \
  && printf 'experimental-features = nix-command flakes\nbuild-users-group =\n' \
       > /etc/nix/nix.conf \
  && curl --proto '=https' --tlsv1.2 -sSf -L https://nixos.org/nix/install \
       | sh -s -- --no-daemon --no-channel-add \
  && for b in /root/.nix-profile/bin/*; do \
       ln -sf "$(readlink -f "$b")" "/usr/local/bin/$(basename "$b")"; \
     done \
  && chown -R sulion:sulion /nix

# The backend and the node read their database URL and service tokens at start
# with the identity the trust appliance issues them (ahara-trust ADR-0002).
# bash, curl, openssl and awscli2 are already installed above; only the signing
# helper and the bootstrap are new.
ARG AWS_SIGNING_HELPER_VERSION=1.8.4
ARG AWS_SIGNING_HELPER_SHA256=b7568acd6e1517a4e1adaee68d52bfd6284a0e5305677166cd83d43a07c815c9
RUN curl -fsSL \
    "https://rolesanywhere.amazonaws.com/releases/${AWS_SIGNING_HELPER_VERSION}/X86_64/Linux/Amzn2023/aws_signing_helper" \
    -o /usr/local/bin/aws_signing_helper \
  && echo "${AWS_SIGNING_HELPER_SHA256}  /usr/local/bin/aws_signing_helper" | sha256sum -c - \
  && chmod 0755 /usr/local/bin/aws_signing_helper

COPY truenas-roles-anywhere-bootstrap /usr/local/bin/truenas-roles-anywhere-bootstrap
RUN chmod 0755 /usr/local/bin/truenas-roles-anywhere-bootstrap

# The archive cycle dumps the durable tables with pg_dump. The appstream
# `postgresql` client above is 16; the TrueNAS server is 18, which a 16
# client refuses to dump. The pgdg client lives beside it under
# /usr/pgsql-18 and the control service is pointed at it explicitly
# (SULION_PG_DUMP), leaving the default psql on PATH unchanged for PTYs.
RUN rpm --import https://download.postgresql.org/pub/repos/yum/keys/PGDG-RPM-GPG-KEY-RHEL \
  && dnf install -y \
       https://download.postgresql.org/pub/repos/yum/reporpms/EL-10-x86_64/pgdg-redhat-repo-latest.noarch.rpm \
  && dnf install -y postgresql18 \
  && dnf clean all \
  && /usr/pgsql-18/bin/pg_dump --version

COPY dist/sulion /usr/local/bin/sulion
COPY dist/sulion-node /usr/local/bin/sulion-node
COPY dist/sulion-devenv /usr/local/bin/sulion-devenv
COPY dist/sulion-ingester /usr/local/bin/sulion-ingester
COPY bin/sulion-agent /opt/sulion/bin/sulion-agent
COPY bin/cl /opt/sulion/bin/cl
COPY bin/co /opt/sulion/bin/co
COPY --chmod=0755 bin/sulion-agy /opt/sulion/bin/sulion-agy
COPY bin/docker /opt/sulion/bin/docker
COPY bin/docker-compose /opt/sulion/bin/docker-compose
COPY bin/with-cred /opt/sulion/bin/with-cred
COPY bin/sulion-retrieve /opt/sulion/bin/sulion-retrieve
COPY bin/sulion-code /opt/sulion/bin/sulion-code
COPY bin/cargo /opt/sulion/bin/cargo
COPY bin/rust-analyzer /opt/sulion/bin/rust-analyzer
COPY docs/toolset.md /opt/sulion/docs/toolset.md
COPY hooks/session-start.sh /opt/sulion/hooks/session-start.sh
COPY hooks/activity-hook.sh /opt/sulion/hooks/activity-hook.sh
COPY entrypoint.sh /opt/sulion/entrypoint.sh
COPY node-entrypoint.sh /opt/sulion/node-entrypoint.sh
COPY storage-maintenance.py /opt/sulion/storage-maintenance.py
RUN chmod +x /usr/local/bin/sulion /usr/local/bin/sulion-node /usr/local/bin/sulion-devenv /usr/local/bin/sulion-ingester /opt/sulion/bin/sulion-agent /opt/sulion/bin/cl /opt/sulion/bin/co /opt/sulion/bin/docker /opt/sulion/bin/docker-compose /opt/sulion/bin/with-cred /opt/sulion/bin/sulion-retrieve /opt/sulion/bin/sulion-code /opt/sulion/bin/cargo /opt/sulion/bin/rust-analyzer /opt/sulion/hooks/session-start.sh /opt/sulion/hooks/activity-hook.sh /opt/sulion/entrypoint.sh /opt/sulion/node-entrypoint.sh
USER sulion
WORKDIR /home/sulion

EXPOSE 8080
ENTRYPOINT ["/usr/bin/dumb-init", "--", \
            "/usr/local/bin/truenas-roles-anywhere-bootstrap", "AWS_RA_BACKEND", "--", \
            "/opt/sulion/entrypoint.sh"]
