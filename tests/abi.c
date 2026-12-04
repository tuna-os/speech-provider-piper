/* SPDX-License-Identifier: GPL-3.0-or-later
 * Layout probe for the Rust FFI declarations in src/piper.rs. */
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <piper.h>

size_t
spp_abi_size (int which)
{
  switch (which)
    {
    case 0: return sizeof (piper_audio_chunk);
    case 1: return offsetof (piper_audio_chunk, is_last);
    case 2: return offsetof (piper_audio_chunk, phonemes);
    case 3: return offsetof (piper_audio_chunk, num_alignments);
    case 4: return sizeof (piper_synthesize_options);
    case 5: return offsetof (piper_synthesize_options, noise_w_scale);
    case 6: return sizeof (piper_create_options);
    case 7: return offsetof (piper_create_options, openjtalk_dict_dir);
    case 8: return _Alignof (piper_audio_chunk);
    default: return (size_t) -1;
    }
}
