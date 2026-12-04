/* SPDX-License-Identifier: GPL-3.0-or-later */
/* spiel-bench: measure time-to-first-audio and cancel latency of a Spiel
 * speech provider through libspiel.
 *
 * Usage: spiel-bench PROVIDER VOICE_ID MODE [ARGS]
 *   MODE=first TEXT [N]       speak TEXT N times, report first-audio latency
 *   MODE=cancel LONG SHORT N   speak LONG, cancel 400 ms after first audio,
 *                             immediately speak SHORT; report cancel latency,
 *                             provider CPU-stop latency and respeak latency
 *
 * The sink is a fakesink.  For "first" it is unsynchronised (measures pure
 * synthesis latency); for "cancel" it is clock-synchronised so the provider
 * still has work pending when the utterance is cancelled, like real playback.
 */
#include <gst/gst.h>
#include <spiel.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static GMainLoop *loop;
static SpielSpeaker *speaker;
static SpielVoice *voice;
static gint64 t_speak, t_first, t_cancel, t_canceled;
static gboolean got_first;
static double peak;
static guint64 n_samples;
static int provider_pid = -1;

static gint64
now_us (void)
{
  return g_get_monotonic_time ();
}

static GstPadProbeReturn
probe_cb (GstPad *pad, GstPadProbeInfo *info, gpointer data)
{
  GstBuffer *buf = GST_PAD_PROBE_INFO_BUFFER (info);
  GstMapInfo map;
  if (buf && gst_buffer_map (buf, &map, GST_MAP_READ))
    {
      /* audioconvert output: we force S16LE via capsfilter */
      const gint16 *s = (const gint16 *) map.data;
      gsize n = map.size / 2;
      double p = 0;
      for (gsize i = 0; i < n; i++)
        {
          double v = abs (s[i]) / 32768.0;
          if (v > p)
            p = v;
        }
      n_samples += n;
      if (p > peak)
        peak = p;
      if (!got_first && p > 0.001)
        {
          got_first = TRUE;
          t_first = now_us ();
        }
      gst_buffer_unmap (buf, &map);
    }
  return GST_PAD_PROBE_OK;
}

static guint64
proc_cpu_ticks (int pid)
{
  char path[64], buf[1024];
  snprintf (path, sizeof path, "/proc/%d/stat", pid);
  FILE *f = fopen (path, "r");
  if (!f)
    return 0;
  size_t n = fread (buf, 1, sizeof buf - 1, f);
  fclose (f);
  buf[n] = 0;
  char *p = strrchr (buf, ')');
  if (!p)
    return 0;
  unsigned long utime = 0, stime = 0;
  /* fields after ")": state(3) ... utime(14) stime(15) */
  sscanf (p + 2, "%*c %*d %*d %*d %*d %*d %*u %*u %*u %*u %*u %lu %lu",
          &utime, &stime);
  return utime + stime;
}

static void
on_finished (SpielSpeaker *s, SpielUtterance *u, gpointer d)
{
  g_main_loop_quit (loop);
}

static void
on_canceled (SpielSpeaker *s, SpielUtterance *u, gpointer d)
{
  t_canceled = now_us ();
  g_main_loop_quit (loop);
}

static void
on_error (SpielSpeaker *s, SpielUtterance *u, GError *e, gpointer d)
{
  g_printerr ("utterance error: %s\n", e->message);
  g_main_loop_quit (loop);
}

static void
speak (const char *text)
{
  g_autoptr (SpielUtterance) u = spiel_utterance_new (text);
  spiel_utterance_set_voice (u, voice);
  if (g_getenv ("SPIEL_RATE"))
    spiel_utterance_set_rate (u, g_ascii_strtod (g_getenv ("SPIEL_RATE"), NULL));
  got_first = FALSE;
  peak = 0;
  n_samples = 0;
  t_speak = now_us ();
  spiel_speaker_speak (speaker, u);
}

static gboolean
cancel_when_playing (gpointer d)
{
  static gint64 delay = -1;
  if (delay < 0)
    delay = g_getenv ("CANCEL_AFTER_MS") ? atoi (g_getenv ("CANCEL_AFTER_MS")) * 1000 : 400000;
  if (!got_first || now_us () - t_first < delay)
    return G_SOURCE_CONTINUE;
  t_cancel = now_us ();
  spiel_speaker_cancel (speaker);
  return G_SOURCE_REMOVE;
}

static gboolean
timeout_cb (gpointer d)
{
  g_printerr ("timeout\n");
  exit (2);
}

static int
get_provider_pid (const char *name)
{
  g_autoptr (GDBusConnection) bus = g_bus_get_sync (G_BUS_TYPE_SESSION, NULL, NULL);
  g_autoptr (GVariant) r = g_dbus_connection_call_sync (
      bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
      "org.freedesktop.DBus", "GetConnectionUnixProcessID",
      g_variant_new ("(s)", name), G_VARIANT_TYPE ("(u)"), 0, -1, NULL, NULL);
  guint32 pid = 0;
  if (r)
    g_variant_get (r, "(u)", &pid);
  return pid ? (int) pid : -1;
}

int
main (int argc, char **argv)
{
  gst_init (&argc, &argv);
  if (argc < 4)
    {
      g_printerr ("usage: %s PROVIDER VOICE_ID first TEXT [N] | cancel LONG SHORT N\n", argv[0]);
      return 1;
    }
  const char *provider = argv[1], *voice_id = argv[2], *mode = argv[3];
  g_autoptr (GError) err = NULL;
  speaker = spiel_speaker_new_sync (NULL, &err);
  if (!speaker)
    {
      g_printerr ("speaker: %s\n", err->message);
      return 1;
    }

  GListModel *voices = spiel_speaker_get_voices (speaker);
  for (guint i = 0; i < g_list_model_get_n_items (voices); i++)
    {
      g_autoptr (SpielVoice) v = g_list_model_get_item (voices, i);
      g_autoptr (SpielProvider) p = spiel_voice_get_provider (v);
      if (g_str_equal (spiel_voice_get_identifier (v), voice_id) &&
          g_str_equal (spiel_provider_get_well_known_name (p), provider))
        voice = g_object_ref (v);
    }
  if (!voice)
    {
      g_printerr ("voice %s/%s not found\n", provider, voice_id);
      return 1;
    }
  provider_pid = get_provider_pid (provider);

  gboolean sync = g_str_equal (mode, "cancel");
  GstElement *bin = gst_parse_bin_from_description (
      sync ? "capsfilter caps=audio/x-raw,format=S16LE ! fakesink name=fs sync=true"
           : "capsfilter caps=audio/x-raw,format=S16LE ! fakesink name=fs sync=false",
      TRUE, &err);
  GstElement *fs = gst_bin_get_by_name (GST_BIN (bin), "fs");
  GstPad *pad = gst_element_get_static_pad (fs, "sink");
  gst_pad_add_probe (pad, GST_PAD_PROBE_TYPE_BUFFER, probe_cb, NULL, NULL);
  g_object_set (speaker, "sink", bin, NULL);

  g_signal_connect (speaker, "utterance-finished", G_CALLBACK (on_finished), NULL);
  g_signal_connect (speaker, "utterance-canceled", G_CALLBACK (on_canceled), NULL);
  g_signal_connect (speaker, "utterance-error", G_CALLBACK (on_error), NULL);
  loop = g_main_loop_new (NULL, FALSE);
  g_timeout_add_seconds (120, timeout_cb, NULL);

  if (g_str_equal (mode, "first"))
    {
      const char *text = argv[4];
      int n = argc > 5 ? atoi (argv[5]) : 5;
      for (int i = 0; i < n; i++)
        {
          speak (text);
          g_main_loop_run (loop);
          printf ("first_audio_ms=%.1f peak=%.3f seconds=%.2f run=%d\n",
                  got_first ? (t_first - t_speak) / 1000.0 : -1.0, peak,
                  n_samples / 22050.0, i);
          fflush (stdout);
        }
    }
  else if (g_str_equal (mode, "cancel"))
    {
      const char *long_text = argv[4], *short_text = argv[5];
      int n = argc > 6 ? atoi (argv[6]) : 5;
      long hz = sysconf (_SC_CLK_TCK);
      for (int i = 0; i < n; i++)
        {
          /* (a) cancel only: client-visible cancel latency and how long the
           * provider keeps burning CPU after the pipe is closed */
          speak (long_text);
          g_timeout_add (2, cancel_when_playing, NULL);
          g_main_loop_run (loop);
          double cancel_ms = (t_canceled - t_cancel) / 1000.0;
          double busy_ms = -1;
          if (provider_pid > 0)
            {
              guint64 last = proc_cpu_ticks (provider_pid);
              gint64 last_change = t_cancel;
              while (now_us () - last_change < 500000)
                {
                  g_usleep (2000);
                  guint64 c = proc_cpu_ticks (provider_pid);
                  if (c != last)
                    {
                      last = c;
                      last_change = now_us ();
                    }
                }
              busy_ms = (last_change - t_cancel) / 1000.0;
            }
          /* (b) cancel and immediately respeak, as a screen reader does on
           * every key press */
          speak (long_text);
          g_timeout_add (2, cancel_when_playing, NULL);
          g_main_loop_run (loop);
          speak (short_text);
          gint64 respeak_start = t_speak;
          g_main_loop_run (loop);
          double respeak_ms = got_first ? (t_first - respeak_start) / 1000.0 : -1;
          printf ("cancel_to_canceled_ms=%.1f provider_cpu_after_cancel_ms=%.0f "
                  "respeak_first_audio_ms=%.1f run=%d (clk %ldHz)\n",
                  cancel_ms, busy_ms, respeak_ms, i, hz);
          fflush (stdout);
          g_usleep (500000);
        }
    }
  return 0;
}
