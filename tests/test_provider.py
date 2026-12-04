# SPDX-License-Identifier: GPL-3.0-or-later
"""Drive the Piper provider through libspiel (run by test-provider.sh).

Checks: voices are listed with the Speech Provider interface unchanged,
synthesis produces non-silent S16 audio, sentence and SSML mark events
arrive, rate and pitch change the output, and cancel stops the stream.
"""

import array
import math
import sys
import time

import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstApp", "1.0")
gi.require_version("Spiel", "1.0")
from gi.repository import GLib, Gst, GstApp, Spiel  # noqa: E402

Gst.init(None)
failures = []


def check(cond, what):
    print(("ok   " if cond else "FAIL ") + what, flush=True)
    if not cond:
        failures.append(what)


speaker = Spiel.Speaker.new_sync(None)
voices = speaker.props.voices
piper = [
    voices.get_item(i)
    for i in range(voices.get_n_items())
    if voices.get_item(i).props.provider.props.well_known_name == "ai.piper.Speech.Provider"
]
check(len(piper) > 0, f"piper voices listed ({len(piper)})")
if not piper:
    sys.exit(1)
voice = piper[0]
print(f"     voice {voice.props.name!r} id={voice.props.identifier!r} "
      f"langs={list(voice.props.languages)} format={voice.get_output_format()!r}")
check(voice.get_output_format().startswith("audio/x-spiel,format=S16LE,channels=1,rate="),
      "output format unchanged")
features = int(voice.props.features)
check(features & int(Spiel.VoiceFeature.EVENTS_SENTENCE) != 0, "EVENTS_SENTENCE advertised")
check(features & int(Spiel.VoiceFeature.EVENTS_SSML_MARK) != 0, "EVENTS_SSML_MARK advertised")

# capture audio with an appsink
samples = array.array("h")
first_buffer = [None]
bin_ = Gst.parse_bin_from_description(
    "capsfilter caps=audio/x-raw,format=S16LE,channels=1 ! appsink name=sink sync=false emit-signals=true", True)
sink = bin_.get_by_name("sink")


def on_sample(appsink):
    s = appsink.emit("pull-sample")
    buf = s.get_buffer()
    ok, info = buf.map(Gst.MapFlags.READ)
    if ok:
        if first_buffer[0] is None:
            first_buffer[0] = time.monotonic()
        samples.frombytes(bytes(info.data))
        buf.unmap(info)
    return Gst.FlowReturn.OK


sink.connect("new-sample", on_sample)
speaker.props.sink = bin_

# libspiel (up to at least 1.0.5) emits mark-reached with a NULL name: it
# reads the field "name" while its provider source posts "mark_name". Read
# the marks from the pipeline's bus instead.
stream_marks = []


def on_sync_message(bus, msg):
    st = msg.get_structure()
    if st and st.get_name() == "SpielGoingToSpeak":
        ok, kind = st.get_uint("event_type")
        if ok and kind == 4:  # SPEECH_PROVIDER_EVENT_TYPE_MARK
            stream_marks.append(st.get_string("mark_name"))


bus = bin_.get_parent().get_bus()
bus.enable_sync_message_emission()
bus.connect("sync-message::element", on_sync_message)

events = []
loop = GLib.MainLoop()
speaker.connect("utterance-finished", lambda s, u: (events.append(("finished",)), loop.quit()))
speaker.connect("utterance-canceled", lambda s, u: (events.append(("canceled",)), loop.quit()))
speaker.connect("utterance-error", lambda s, u, e: (events.append(("error", e.message)), loop.quit()))
speaker.connect("sentence-started", lambda s, u, a, b: events.append(("sentence", a, b)))
speaker.connect("mark-reached", lambda s, u, name: events.append(("mark", name)))


def speak(text, ssml=False, rate=1.0, pitch=1.0, cancel_after=None):
    del samples[:]
    events.clear()
    stream_marks.clear()
    first_buffer[0] = None
    u = Spiel.Utterance(text=text, voice=voice, is_ssml=ssml, rate=rate, pitch=pitch)
    t0 = time.monotonic()
    speaker.speak(u)
    if cancel_after is not None:
        def maybe_cancel():
            if first_buffer[0] and time.monotonic() - first_buffer[0] > cancel_after:
                speaker.cancel()
                return False
            return True
        GLib.timeout_add(5, maybe_cancel)
    GLib.timeout_add_seconds(60, loop.quit)
    loop.run()
    first = (first_buffer[0] - t0) * 1000 if first_buffer[0] else None
    return first


def rms():
    return math.sqrt(sum(x * x for x in samples) / len(samples)) if samples else 0.0


text = "Hello world. This is Piper, through libpiper."
first = speak(text)
n = len(samples)
check(events and events[-1] == ("finished",), f"utterance finished {events[-1:]}")
check(n > 8000 and rms() > 300, f"audio is non-silent ({n} samples, rms {rms():.0f})")
sentences = [e for e in events if e[0] == "sentence"]
check(len(sentences) == 2, f"two sentence events {sentences}")
if len(sentences) == 2:
    a, b = sentences[1][1:]
    check(text[a:b].strip() == "This is Piper, through libpiper.", f"sentence range {text[a:b]!r}")
print(f"     first audio after {first:.0f} ms" if first else "     no audio")

speak('<speak>One. <mark name="m1"/>Two. <break time="200ms"/><mark name="m2"/>'
      '<say-as interpret-as="characters">abc</say-as>.</speak>', ssml=True)
check(stream_marks == ["m1", "m2"], f"SSML marks in the stream {stream_marks}")
marks = [e[1] for e in events if e[0] == "mark"]
check(len(marks) == 2, f"two mark-reached signals {marks}")
check(rms() > 300, "SSML audio is non-silent")

speak(text, rate=2.0)
fast = len(samples)
check(fast < n * 0.7, f"rate 2.0 is shorter ({fast} vs {n})")

speak(text, pitch=1.5)
high = len(samples)
check(abs(high - n) < n * 0.25 and rms() > 300, f"pitch 1.5 keeps the length ({high} vs {n})")

long_text = " ".join(["This sentence is here to keep the synthesizer busy for a while."] * 10)
speak(long_text, cancel_after=0.2)
check(events and events[-1] == ("canceled",), "cancel")

speak("Still alive after a cancel.")
check(events and events[-1] == ("finished",) and rms() > 300, "speaks after a cancel")

if failures:
    print(f"{len(failures)} failure(s)")
    sys.exit(1)
print("all passed")
