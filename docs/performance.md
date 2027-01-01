# Kinectic performance

![HD geometry throughput rose from 12.0 to 29.5 accepted frames per second](performance.svg)

The native driver fused **29.5 depth frames/s** during a 105-second stationary HD test. The live mesh refreshed **17.8 times/s**. The GPU can redraw the same mesh between updates.

In a separate replay of **1,864 saved views**, the previous build put 1,753 views into meshes. The updated recovery pass used **1,858**, including 105 views in five independent close-up meshes. Six views remained unplaced. These counts describe coverage in three recordings. They do not establish dimensional accuracy.

## Hardware and test conditions

The sensor tests used a Kinect model 1473, firmware 5.1.4, on Windows 11 Pro with a Ryzen 9 9900X and GeForce RTX 5080. The camera faced a stationary room. The runs differed in length. Movement, lighting and scene complexity affect tracking.

| Test | Observed result |
| --- | --- |
| Reference HD path, paired views only | 217 accepted in 18.10 s · **12.0/s** |
| [Native HD path](https://github.com/AdamNolle/Kinectic/commit/bbc06277d32c), extra depth on | 3,095 accepted in 105.02 s · **29.5/s** |
| Live mesh updates | 1,865 in 105.02 s · **17.8/s** |
| Sensor streams | 29.90 Hz depth · 11.97 Hz color · 8.35 ms mean timestamp difference |
| Smooth motion, 640 × 480 color | 585 accepted in 20.03 s · **29.2/s** |
| WSL2 via Windows USB bridge | 354 accepted in 12.01 s · **29.5/s** |
| Raw sensor stream in memory | 824.2 MB at **27.3 MB/s** |
| Five forced stream interruptions | Fresh pairs resumed in **613–856 ms** |
| GPU viewport during 12-pair/s playback | **154 redraws/s** over 10 s |
| Orbiting 9.63 million triangles with three HD photos | **160 redraws/s** over 6 s |

The 105-second test had zero tracking rejections, decoder overruns or restarts. The driver discarded eight incomplete depth frames and three incomplete color frames, including startup. The 10-second GPU playback fused 109 frames, rejected 10 and opened four sections.

Close the viewer and run the sensor checks one at a time. For the playback test, substitute a recording with at least 120 paired views.

```sh
kinectic --probe-hd
kinectic --verify-hd 105
kinectic --verify-raw 30
kinectic --benchmark-scan Recording-123 1
```

To compare recovery, run `--recover-sections` with 10 mm spacing on each build and a fresh output directory. Count unique view IDs in `sections.json` only for sections with a saved mesh. The [earlier build](https://github.com/AdamNolle/Kinectic/commit/575c3f9) also counted five views whose sections produced no triangles.

[Back to Kinectic](../README.md)
