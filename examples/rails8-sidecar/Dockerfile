FROM rust:1.93-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY examples/rails8-sidecar/Cargo.toml ./examples/rails8-sidecar/
COPY examples/rails8-sidecar/src ./examples/rails8-sidecar/src
ENV CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1
RUN cargo test --locked --workspace && cargo build --locked --release -p rails8-sidecar

FROM ruby:3.4.13-slim-bookworm AS ruby

# Reuse the Bookworm base compiler and headers for Ruby native extensions
# without invalidating the gem cache whenever Rust source files change.
FROM rust:1.93-bookworm AS gems
COPY --from=ruby /usr/local/ /usr/local/
WORKDIR /app
ENV GEM_HOME=/usr/local/bundle PATH="/usr/local/bundle/bin:${PATH}" \
    BUNDLE_JOBS=1 BUNDLE_FROZEN=true MAKEFLAGS=-j1
COPY Gemfile Gemfile.lock ./
RUN gem install --no-document bundler -v 4.0.8 && bundle install

FROM ruby AS runtime
WORKDIR /app
COPY --from=gems /usr/local/bundle /usr/local/bundle
COPY --from=build /src/target/release/rails8-sidecar /usr/local/bin/rails8-sidecar
COPY Gemfile Gemfile.lock ./
COPY examples/rails8-sidecar ./examples/rails8-sidecar
ENV BUNDLE_FROZEN=true LANG=C.UTF-8 LC_ALL=C.UTF-8 SIDECAR=/usr/local/bin/rails8-sidecar
USER 65534:65534
RUN bundle exec ruby -rpg -rrails -e 'puts Rails.version' && \
    BRIDGE_HMAC_SECRET="$(ruby -rsecurerandom -e 'print SecureRandom.hex(32)')" rails8-sidecar sign smoke 1 </dev/null >/dev/null
ENTRYPOINT ["examples/rails8-sidecar/bin/publish"]
