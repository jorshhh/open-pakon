# What tool/windows/build.sh needs to build the Windows app on a Mac or Linux (as open-pakon's
# packaging/windows/Dockerfile, plus Wine for Flutter's gen_snapshot.exe):
#   docker build --platform linux/amd64 -t pakon-invert-win-build tool/windows   (build.sh does this itself)
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y \
        --no-install-recommends ca-certificates curl git cmake ninja-build make gcc libc6-dev \
        gcc-mingw-w64-x86-64-posix g++-mingw-w64-x86-64-posix binutils-mingw-w64-x86-64 \
        pkg-config libclang-dev nsis wine wine64 python3 \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH WINEDEBUG=-all
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
        --default-toolchain 1.99.0 --target x86_64-pc-windows-gnu --no-modify-path \
    && chmod -R a+rwX /usr/local/cargo /usr/local/rustup
