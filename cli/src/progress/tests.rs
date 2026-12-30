use std::cell::Cell;

use super::*;

thread_local! {
    pub static WORK: Cell<usize> = const { Cell::new(0) };
}

struct Run {
    parser: Parser,
    now: Instant,
}

impl Run {
    fn new() -> Self {
        Self {
            parser: Parser::new(None),
            now: Instant::now(),
        }
    }

    fn feed(&mut self, text: &str) -> Option<Progress> {
        self.parser.push(Stream::Stdout, text.as_bytes(), self.now);
        self.parser.latest()
    }

    fn wait(&mut self, seconds: u64) -> Option<Progress> {
        self.now += Duration::from_secs(seconds);
        self.parser.settle(self.now);
        self.parser.latest()
    }
}

fn percent(value: f64) -> Option<Progress> {
    Some(Progress::Percent { value })
}

fn steps(current: u64, total: u64) -> Option<Progress> {
    Some(Progress::Steps { current, total })
}

/// The result after all of `text`, with a pause at the end.
fn parse(text: &str) -> Option<Progress> {
    let mut run = Run::new();
    run.feed(text);
    run.wait(0)
}

#[track_caller]
fn expect(cases: &[(&str, Option<Progress>)]) {
    for (text, expected) in cases {
        assert_eq!(parse(text), *expected, "{text:?}");
    }
}

#[test]
fn accepts_strong_context_at_once() {
    expect(&[
        ("42%\n", percent(42.0)),
        ("  42.5 %\n", percent(42.5)),
        ("⠋ 42%\n", percent(42.0)),
        ("- 42%\n", percent(42.0)),
        ("(3/15)\n", steps(3, 15)),
        ("3 / 15\n", steps(3, 15)),
        ("3 of 15\n", steps(3, 15)),
        ("42% (3/15)\n", percent(42.0)),
        ("\rfoo 42% bar", percent(42.0)),
        ("foo ██████░░░░ 42% bar\n", percent(42.0)),
        ("foo [=>        ]  5% bar\n", percent(5.0)),
        ("foo [          ]  0% bar\n", percent(0.0)),
        ("######                  27.3%\n", percent(27.3)),
        ("[3/15] foo\n", steps(3, 15)),
        ("[ 42%] foo\n", percent(42.0)),
        ("(3/15) foo\n", steps(3, 15)),
        ("[3/15] retry failed foo\n", steps(3, 15)),
        ("[12:00:01] [3/15] foo\n", steps(3, 15)),
        ("#8 [3/15] RUN foo\n", steps(3, 15)),
        ("Progress: 42%\n", percent(42.0)),
        ("progress=42%\n", percent(42.0)),
        ("Step 3/15: foo\n", steps(3, 15)),
        ("Rendering frame 3 of 15\n", steps(3, 15)),
        ("Uploading my file 42%\n", percent(42.0)),
        ("foo 42% done\n", percent(42.0)),
        ("1,234 / 5,678 files\n", steps(1234, 5678)),
        ("\x1b[32mEpoch\x1b[0m \x1b[1m3\x1b[0m/15\n", steps(3, 15)),
        ("\x1b]9;4;1;42\x07", percent(42.0)),
    ]);
}

#[test]
fn rejects_everything_that_is_not_progress() {
    // Each line rises, uses a progress word and is printed twice, so only the token itself or its
    // meaning can reject it.
    for template in [
        "file 2026/12/@",
        "file 12/@/2026",
        "file 1.@/30",
        "file v@/30",
        "file https://example.com/@/30",
        "file https://example.com/?a=@%",
        "file src/@/30.png",
        "file /@/30",
        "file @/30.png",
        "file @/30/x",
        "file C:\\@/30",
        "file 10:@/30",
        "file @/30:15",
        "file @/10",
        "file @/1",
        "file -@%",
        "file +@%",
        "file <@%",
        "file > @%",
        "file ~@%",
        "file 5-@%",
        "file 5 - @%",
        "file 5–@%",
        "file 5% -> @%",
        "file from 5% to @%",
        "file at least @%",
        "file 1@0%",
        "file a@%",
        "file @%20b",
        "file @%d",
        "file @x/30x",
        "file @MB/30MB",
        "file _@/30",
        "file @/30%",
        "Coverage: @%",
        "file coverage @% of lines",
        "Statements   : @% ( @/30 )",
        "Lines        : @% ( @/30 )",
        "CPU usage: @%",
        "cpu [||||||||    @%]",
        "Memory @%",
        "Memory: @/30 GB",
        "Disk ████████░░░ @%",
        "Battery @%",
        "loss: @%",
        "test accuracy=@%",
        "file is @% smaller",
        "file is @% faster than before",
        "file reduced by @%",
        "file saved @%",
        "compression ratio @%",
        "@% tests passed, 1 tests failed out of 9",
        "@ of 30 tests failed",
        "download attempt @/30",
        "@% remaining",
        "@ of 30 files left",
        "12/@ 10:00:01 building",
        "src/app.py      120     10    @%",
        "TOTAL           120     10    @%",
    ] {
        for prefix in ["", "\r"] {
            let mut run = Run::new();
            for value in ["11", "12", "13"] {
                run.feed(&format!("{prefix}{}\n", template.replace('@', value)));
            }
            // A redraw is no reason to believe a table either, but such a table does not exist.
            if prefix == "\r" && template.contains("120") {
                continue;
            }
            assert_eq!(run.wait(5), None, "{prefix:?} {template:?}");
        }
    }
}

#[test]
fn needs_a_rise_without_context() {
    let mut run = Run::new();
    assert_eq!(run.feed("foo 10%\n"), None);
    assert_eq!(run.feed("foo 10%\n"), None);
    assert_eq!(run.feed("foo 9%\n"), None);
    assert_eq!(run.feed("bar 11%\n"), None);
    assert_eq!(run.feed("foo 12%\n"), percent(12.0));
    // Once accepted, a new phase may start lower.
    assert_eq!(run.feed("foo 1%\n"), percent(1.0));

    let mut run = Run::new();
    assert_eq!(run.feed("foo 3/15\n"), None);
    assert_eq!(run.feed("foo 4/16\n"), None);
    assert_eq!(run.feed("foo 5/16\n"), steps(5, 16));

    // Two values on one line are not a rise.
    assert_eq!(parse("foo 10% bar 20%\n"), None);
}

#[test]
fn prefers_the_percentage_unless_only_the_counter_is_strong() {
    assert_eq!(parse("Rendering 3/15 20%\n"), percent(20.0));
    assert_eq!(parse("[3/15] foo bar baz qux 20%\n"), steps(3, 15));
    assert_eq!(parse("[3/15] foo.js (saved 42%)\n"), steps(3, 15));
}

#[test]
fn keeps_one_display_until_it_is_silent() {
    let mut run = Run::new();
    assert_eq!(run.feed("Downloading 10%\n"), percent(10.0));
    run.wait(1);
    assert_eq!(run.feed("Step 3/15\n"), percent(10.0));
    run.wait(1);
    assert_eq!(run.feed("Downloading 11%\n"), percent(11.0));
    assert_eq!(run.wait(2), percent(11.0));
    // The other one said nothing more, but its value is now the best that is known.
    assert_eq!(run.wait(1), steps(3, 15));
    run.wait(3);
    assert_eq!(run.feed("Downloading 1%\n"), percent(1.0));
}

#[test]
fn follows_one_counter_through_different_texts() {
    let mut run = Run::new();
    run.feed("Compiling a.c 3/15\n");
    assert_eq!(run.feed("Linking b 4/15\n"), steps(4, 15));
    assert_eq!(run.feed("[5/16] foo\n"), steps(4, 15));
}

#[test]
fn reports_lower_values_of_a_new_phase() {
    let mut run = Run::new();
    assert_eq!(run.feed("\r 90%\r 100%"), percent(100.0));
    assert_eq!(run.feed("\r 3%"), percent(3.0));
}

#[test]
fn handles_any_chunking() {
    let text = "Building é\r\n\x1b[2K\r ██░ Rendering 41/150 \x1b[0m\r ██░ Rendering 42/150 ok";
    for size in 1..12 {
        let mut run = Run::new();
        for chunk in text.as_bytes().chunks(size) {
            run.parser.push(Stream::Stdout, chunk, run.now);
            let seen = run.parser.latest();
            assert!(
                [None, steps(41, 150), steps(42, 150)].contains(&seen),
                "{size}: {seen:?}"
            );
        }
        assert_eq!(run.wait(0), steps(42, 150));
    }
}

/// Characters examined for each byte of output, after `prefix`.
fn work_per_byte(pattern: Option<&str>, prefix: &str, unit: &str, chunk: usize) -> usize {
    const BYTES: usize = 12_000;
    let mut parser = Parser::new(pattern.map(|p| Pattern::parse(p).unwrap()));
    let now = Instant::now();
    parser.push(Stream::Stdout, prefix.as_bytes(), now);
    let bytes = unit.repeat(BYTES.div_ceil(unit.len()));
    WORK.set(0);
    for chunk in bytes.as_bytes().chunks(chunk) {
        parser.push(Stream::Stdout, chunk, now);
    }
    WORK.get() / bytes.len()
}

#[test]
fn work_grows_only_with_the_output() {
    let full = |unit: &str| unit.repeat(4090 / unit.len());
    let prefixes = [
        String::new(),
        full("1/2 "),
        full("42% "),
        full("a "),
        full("cpu 42%"),
        format!("42% {}", full(" ")),
        format!("{} 3/15", full("█")),
    ];
    let units = [
        "x\x08",
        "x\x08\x08",
        "1/2\x08",
        "\r1/2",
        "\r",
        "\x1b[A",
        "1/2\x1b[A",
        "\x1b[2K1/2",
        "1/2 ",
        "1/2,",
        "42% ",
        "1 of 2 ",
        "[1/2]",
        "[",
        "(",
        "|",
        ">",
        "<-",
        "[ ",
        "| ",
        "=",
        "1",
        "1.",
        " ",
        "a",
        "a/1 ",
        "1/2\n",
        "a 1/2\n",
        "\x1b]9;4;1;5\x07",
        "\x1b]",
        "é█",
    ];
    for prefix in &prefixes {
        for unit in units {
            for chunk in [1, 7, 4096] {
                for pattern in [None, Some(r"(\d+)/(\d+)")] {
                    let work = work_per_byte(pattern, prefix, unit, chunk);
                    assert!(
                        work <= 100,
                        "{work} per byte: {:?} {unit:?} {chunk} {pattern:?}",
                        prefix.chars().take(8).collect::<String>()
                    );
                }
            }
        }
    }
}

#[test]
fn follows_displays_that_use_backspace() {
    // A spinner behind the value.
    let mut run = Run::new();
    run.feed("Building 42% |");
    for frame in ["\x08/", "\x08-", "\x08\\", "\x08|"] {
        assert_eq!(run.feed(frame), percent(42.0));
    }
    // Only the value is written again, behind a long name.
    let mut run = Run::new();
    run.feed(&format!("{}  1%", "name ".repeat(40)));
    for value in 2..=60 {
        run.feed(&format!("\x08\x08\x08{value:2}%"));
    }
    assert_eq!(run.wait(0), percent(60.0));
}

#[test]
fn lists_and_tables_are_not_progress() {
    for text in [
        "  adding: src/a.js (deflated @%)",
        "  adding: src/a.js (stored @%)",
        "NAME       READY   STATUS    RESTARTS   AGE\nweb-7f9c   @/30   Running   0          5m",
        "job-x      @/30   Completed   0   5m",
        "default\tweb\t@/30\tRunning\t0\t5m",
        "web 3/@ ready",
        "Listening on ports @/443",
        "Listening on port @/443",
        "READY: @/30",
        "a1b2c3   nginx:1.27   \"/docker-entrypoint.…\"   3 minutes ago   Up 3 minutes   0.0.0.0:80->@/tcp   web",
        "a1b2c3   web   @%   12.5MiB / 1.9GiB   0.62%   1.2kB / 0B   11",
        "shop   default   @   2026-12-30 10:00:00.12 +0000 UTC   deployed   shop-1.2.3   1.16.0",
        "web   Deployment   @/30   30   30   5m",
        "/dev/sda1        50G   20G   30G  @% /",
        "C:/Program Files/Git  1.9T  1.5T  390G  @% /",
        " src/a.js | 15 +++++++++------\n @ files changed, 30 insertions(+), 2 deletions(-)",
        " rename src/{a.js => b.js} (@%)",
        " rename a.js => b.js (@%)",
        "a.txt:\t @.3% -- replaced with a.txt.gz",
        "a.txt:\t @.3% -- created a.txt.gz",
    ] {
        let mut run = Run::new();
        for value in ["11", "12", "13"] {
            run.feed(&format!("{}\n", text.replace('@', value)));
            run.wait(1);
        }
        assert_eq!(run.wait(5), None, "{text:?}");
    }
    expect(&[
        ("web-1 1/3 Running\nweb-2 2/3 Running\n", None),
        ("server 1: 1/3 up\nserver 2: 2/3 up\n", None),
        ("web 1/3 5m\napi 2/3 6m\n", None),
        ("src/a1.py 90%\nsrc/a2.py 95%\n", None),
        ("  adding: src/a.js (62%)\n", None),
        ("compiling the big thing for you 42%\n", None),
    ]);
    // Later, other numbers on the line may differ.
    let mut run = Run::new();
    assert_eq!(run.feed("foo 10% 3MB\n"), None);
    run.wait(1);
    assert_eq!(run.feed("foo 12% 4MB\n"), percent(12.0));
}

#[test]
fn waits_before_it_trusts_an_open_counter() {
    let mut run = Run::new();
    assert_eq!(run.feed("\r3/15"), None);
    assert!(run.parser.needs_settle());
    assert_eq!(run.wait(0), steps(3, 15));
    assert!(!run.parser.needs_settle());
    assert_eq!(run.feed("0 "), steps(3, 150));
}

#[test]
fn streams_do_not_mix() {
    let mut run = Run::new();
    run.parser.push(Stream::Stdout, b"Step 3/", run.now);
    run.parser.push(Stream::Stderr, b"99 warnings\n", run.now);
    run.parser.push(Stream::Stdout, b"15\n", run.now);
    assert_eq!(run.parser.latest(), steps(3, 15));
}

#[test]
fn utf16_output_is_readable() {
    let bytes: Vec<u8> = "Progress: 42%\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut run = Run::new();
    run.parser.push(Stream::Stdout, &bytes, run.now);
    assert_eq!(run.parser.latest(), percent(42.0));
}

#[test]
fn survives_garbage() {
    let mut run = Run::new();
    let mut state = 1u32;
    let bytes: Vec<u8> = (0..200_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let pick = (state >> 16) as usize;
            if pick.is_multiple_of(3) {
                (pick >> 4) as u8
            } else {
                b"0123/% \r\n\x1b[]=#>|()<-.of"[pick % 23]
            }
        })
        .collect();
    for chunk in bytes.chunks(777) {
        run.parser.push(Stream::Stdout, chunk, run.now);
        match run.parser.latest() {
            Some(Progress::Percent { value }) => assert!((0.0..=100.0).contains(&value)),
            Some(Progress::Steps { current, total }) => assert!(current <= total && total > 1),
            _ => {}
        }
    }
}

#[test]
fn real_tools() {
    expect(&[
        // cargo
        (
            "   Compiling serde v1.0.230\n    Building [=====>                   ] 42/187: serde, syn(build)\r",
            steps(42, 187),
        ),
        (
            "   Compiling foo v0.1.0 (C:\\src\\foo)\n    Finished `dev` profile [unoptimized] target(s) in 3.21s\n\
             test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured\n",
            None,
        ),
        // ninja, cmake
        (
            "[3/150] Building CXX object a.o\n[4/150] Linking CXX b.exe\n",
            steps(4, 150),
        ),
        (
            "[ 41%] Building CXX object a.o\n[ 42%] Linking CXX b.exe\n",
            percent(42.0),
        ),
        // npm, vite
        (
            "added 312 packages, and audited 313 packages in 9s\n\n58 packages are looking for funding\n",
            None,
        ),
        (
            "vite v7.1.0 building for production...\ntransforming (42) src/a.ts\n✓ 42 modules transformed.\n\
             dist/assets/index-1a2b.js  143.21 kB │ gzip: 46.10 kB\n✓ built in 1.32s\n",
            None,
        ),
        // webpack
        (
            "<s> [webpack.Progress] 42% building 3/15 modules\n",
            percent(42.0),
        ),
        (
            "10% building 3/15 modules 12 active C:\\src\\a.js\n",
            percent(10.0),
        ),
        // ffmpeg without a total
        (
            "frame=  100 fps= 25 q=28.0 size=     256KiB time=00:00:04.00 bitrate= 524.3kbits/s speed=1.5x    \r\
             frame=  200 fps= 25 q=28.0 size=     512KiB time=00:00:08.00 bitrate= 524.3kbits/s speed=1.5x    \r",
            None,
        ),
        // yt-dlp
        (
            "[youtube] abc: Downloading webpage\n\r[download]  42.0% of   10.00MiB at    1.00MiB/s ETA 00:05",
            percent(42.0),
        ),
        (
            "[download]  42.0% of   10.00MiB at    1.00MiB/s ETA 00:05\n",
            percent(42.0),
        ),
        // pip: megabytes with decimals are not steps
        (
            "     ━━━━━━━━━━╸━━━━━━━━ 10.5/25.3 MB 5.2 MB/s eta 0:00:03\n",
            None,
        ),
        (
            "  42% |█████████████▌                  | 1.2MB 3.4MB/s eta 0:00:01\n",
            percent(42.0),
        ),
        // tqdm
        (
            "\r 42%|████▏     | 42/100 [00:10<00:14,  4.20it/s]",
            percent(42.0),
        ),
        (
            "Epoch 1:  42%|████▏     | 42/100 [00:10<00:14,  4.20it/s, loss=0.123, acc=93%]\n",
            percent(42.0),
        ),
        // Keras
        (
            "42/100 ━━━━━━━━━━━━━━━━━━━━ 3s 10ms/step - accuracy: 0.9130 - loss: 0.2871\n",
            steps(42, 100),
        ),
        // Remotion, hyperframes
        ("Rendered 42/300, time remaining: 12s\n", steps(42, 300)),
        ("Rendering frames ━━━━━━━━━━━━ 42/300\n", steps(42, 300)),
        (
            "  █████████░░░░░░░░░░░  45%  Capturing frame 135/300\n",
            percent(45.0),
        ),
        // jest
        (
            "PASS src/a.test.ts\n\nTest Suites: 1 failed, 2 passed, 3 of 10 total\nTests:       3 failed, 30 passed, 33 total\n",
            steps(3, 10),
        ),
        (
            "All files      |   85.71 |    70.5 |     100 |   85.71 |\n",
            None,
        ),
        // pytest: the percentage at the end is real progress
        (
            "tests/test_a.py ........                  [ 42%]\ntests/test_b.py ...F....                  [ 85%]\n",
            percent(85.0),
        ),
        (
            "[gw0] [ 42%] PASSED tests/test_a.py::test_one\n",
            percent(42.0),
        ),
        (
            "Name            Stmts   Miss  Cover\n-----------------------------------\n\
             src/a.py           20      2    90%\nsrc/b.py           30      1    97%\n\
             -----------------------------------\nTOTAL              50      3    94%\n",
            None,
        ),
        // docker pull and build
        (
            "a1b2c3: Pulling fs layer\n\x1b[1A\x1b[2K\ra1b2c3: Downloading [=====>          ]  12.5MB/50.2MB\r\x1b[1B",
            None,
        ),
        ("[+] Running 3/15\n", steps(3, 15)),
        ("#12 [ 4/15] COPY . .\n", steps(4, 15)),
        // git clone
        (
            "Cloning into 'x'...\nremote: Enumerating objects: 1000, done.        \n\
             remote: Total 1000 (delta 3), reused 3 (delta 0), pack-reused 0\n",
            None,
        ),
        (
            "Receiving objects:  41% (410/1000)\rReceiving objects:  42% (420/1000), 1.20 MiB | 3.00 MiB/s\r",
            percent(42.0),
        ),
        // robocopy
        (
            "\t    New File  \t\t 1.0 m\tfoo.bin\n  0.0%  \r 42.1%  \r",
            percent(42.1),
        ),
        (
            "               Total    Copied   Skipped  Mismatch    FAILED    Extras\n\
             \x20   Files :        10        10         0         0         0         0\n\
             \x20   Speed :             1,234,567 Bytes/sec.\n",
            None,
        ),
        // Maven, Bazel, Gradle, 7-Zip
        (
            "[INFO] Building core 1.0                       [3/15]\n",
            steps(3, 15),
        ),
        ("[1,234 / 5,678] Compiling a.cc; 3s\n", steps(1234, 5678)),
        ("<=====--------> 42% EXECUTING [3s]\n", percent(42.0)),
        ("<-------------> 0% INITIALIZING [0s]\n", percent(0.0)),
        (
            " 41%\x08\x08\x08\x08    \x08\x08\x08\x08 42%",
            percent(42.0),
        ),
    ]);
}

#[test]
fn pattern_replaces_detection() {
    let run = |expression: &str, text: &str| {
        let mut parser = Parser::new(Some(Pattern::parse(expression).unwrap()));
        parser.push(Stream::Stdout, text.as_bytes(), Instant::now());
        parser.latest()
    };
    assert_eq!(run(r"at (\d+)", "42% at 7 x\n"), percent(7.0));
    assert_eq!(run(r"(\d+) von (\d+)", "3 von 15 x\n"), steps(3, 15));
    assert_eq!(
        run(r"(?<total>\d+) total, (?<current>\d+)", "15 total, 3\n"),
        steps(3, 15)
    );
    assert_eq!(run(r"(x)?(?<percent>[\d.]+)", "42.5\n"), percent(42.5));
    assert_eq!(run(r"at (\S+)", "at 142\nat x\n"), None);
    assert_eq!(run(r"(\d+)-(\d+)", "15-3 \n"), None);
    assert_eq!(run(r"at (\d+)", "\x1b]9;4;1;42\x07 42%\n"), None);
    // The number can still grow.
    assert_eq!(run(r"at (\d+)", "at 4"), None);
}

#[test]
fn rejects_unusable_patterns() {
    for bad in [
        "(",
        "no groups",
        r"(\d)(\d)(\d)",
        r"(?<current>\d+)",
        r"(?<percent>\d+) (?<current>\d+)",
        r"(\w{1000}){1000}",
    ] {
        assert!(Pattern::parse(bad).is_err(), "{bad}");
    }
}
