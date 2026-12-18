CC ?= gcc
CFLAGS ?= -O2 -Wall
LIBS = -ljack -lm -lpthread

all: bin/jnam-tuner bin/jnam-tone bin/jnam-metronome bin/jnam-meter bin/jnam-nam

bin/jnam-tuner: src/tuner.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-tuner src/tuner.c $(LIBS)

bin/jnam-tone: src/tone.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-tone src/tone.c $(LIBS)

bin/jnam-metronome: src/metronome.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-metronome src/metronome.c $(LIBS)

bin/jnam-meter: src/meter.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-meter src/meter.c $(LIBS)

bin/jnam-nam: src/nam_host.c
	@mkdir -p bin
	$(CC) $(CFLAGS) -o bin/jnam-nam src/nam_host.c -ljack -ldl -lpthread -lm

web-server:
	cargo build --release --manifest-path web-server/Cargo.toml

web-server-arm64:
	cargo build --release --target aarch64-unknown-linux-gnu --manifest-path web-server/Cargo.toml

clean:
	rm -f bin/jnam-tuner bin/jnam-tone bin/jnam-metronome bin/jnam-meter bin/jnam-nam

.PHONY: all clean
