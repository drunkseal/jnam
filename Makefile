CC ?= gcc
CFLAGS ?= -O2 -Wall
LIBS = -ljack -lm -lpthread

all: bin/jnam-tuner bin/jnam-tone bin/jnam-metronome

bin/jnam-tuner: src/tuner.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-tuner src/tuner.c $(LIBS)

bin/jnam-tone: src/tone.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-tone src/tone.c $(LIBS)

bin/jnam-metronome: src/metronome.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-metronome src/metronome.c $(LIBS)

web-server:
	cargo build --release --manifest-path web-server/Cargo.toml

web-server-arm64:
	cargo build --release --target aarch64-unknown-linux-gnu --manifest-path web-server/Cargo.toml

clean:
	rm -f bin/jnam-tuner bin/jnam-tone bin/jnam-metronome

.PHONY: all clean
