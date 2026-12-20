# The `reylo` Postgres extension: `pgreylo.so`, from src/pgreylo.c with PGXS and this directory's
# Rust crate, the analysis engine, linked in.
#
#   make                both
#   make install        into the server PG_CONFIG names
#   make installcheck   the regression tests, against a running server

EXTENSION = reylo
MODULE_big = pgreylo
OBJS = src/pgreylo.o
DATA = sql/reylo--0.1.0.sql
REGRESS = describe analyze catalog limits depth privileges
REGRESS_OPTS = --inputdir=test --outputdir=test

# Bitcode for the JIT buys nothing here, and needs the clang the server was built with.
override with_llvm := no

# One engine for every server version: it holds nothing of Postgres.
ENGINE = target/release/libpgreylo.a
SHLIB_LINK = $(ENGINE)

PG_CONFIG ?= pg_config
PGXS := $(shell $(PG_CONFIG) --pgxs)
include $(PGXS)

ifneq ($(PORTNAME),darwin)
# The module exports the functions Postgres calls, and none of the engine's.
SHLIB_LINK += -Wl,--exclude-libs,ALL -Wl,--gc-sections -lgcc_s -lm -ldl -lpthread
endif

CARGO ?= cargo
pgreylo$(DLSUFFIX): $(ENGINE)
# Every file of the crates it builds from, so that an install after a build finds it current and
# needs no Rust (a root's PATH has none). Touched, since cargo leaves it alone where nothing it
# compiles changed.
ENGINE_SOURCES := Cargo.toml Cargo.lock build.rs ../Cargo.toml $(wildcard src/*.rs) $(shell find ../engine/core ../engine/postgres ../engine/syntax ../engine/build-support -name target -prune -o -type f -print)
$(ENGINE): $(ENGINE_SOURCES)
	$(CARGO) build --release --locked
	touch $@
