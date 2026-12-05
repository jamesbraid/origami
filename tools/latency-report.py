#!/usr/bin/env python3
"""Summarise the viewer's latency traces.

    tools/latency-report.py GUI_TRACE [FRAMES_TRACE]

GUI_TRACE is what ORIGAMI_GUI_TRACE_LATENCY wrote and FRAMES_TRACE what
ORIGAMI_DISPLAY_TRACE_FRAMES wrote (both name unix microseconds, so the two
runs line up). Prints, for the stretches where the pointer was moving, the
time from a motion sent to the next frame, the gaps between frames, and from
the frames file how fast the guest clock runs against the wall clock and how
many gaps were stalls of QEMU (the guest clock hardly moved).
"""
import bisect
import statistics
import sys


def rows(path):
    for line in open(path):
        parts = line.split()
        if len(parts) >= 2:
            yield int(parts[0]) / 1000.0, parts[1], parts[2:]


def stat(name, values):
    values = sorted(v for v in values if v is not None)
    if not values:
        return
    print(f"{name}: n={len(values)} median {statistics.median(values):.1f} "
          f"p90 {values[int(len(values) * .9)]:.1f} "
          f"p99 {values[int(len(values) * .99)]:.1f} max {values[-1]:.0f} ms")


def after(times, t):
    i = bisect.bisect_right(times, t)
    return times[i] - t if i < len(times) else None


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    ev = list(rows(sys.argv[1]))
    moves = [t for t, k, _ in ev if k == "M"]
    hooks = [t for t, k, _ in ev if k == "H"]
    polls = [t for t, k, _ in ev if k == "P"]
    renders = [t for t, k, _ in ev if k == "R"]
    if moves:
        stat("motion sent -> frame arrives", [after(hooks, t) for t in moves])
        stat("frame arrives -> UI poll", [after(polls, t) for t in hooks])
        stat("UI poll -> render done", [after(renders, t) for t in polls])
        stat("gap between motions", [b - a for a, b in zip(moves, moves[1:])
                                      if b - a < 300])
        gaps, start = [], moves[0]
        spans = []
        for a, b in zip(moves, moves[1:]):
            if b - a > 300:
                spans.append((start, a))
                start = b
        spans.append((start, moves[-1]))
        for a, b in spans:
            inside = [t for t in hooks if a <= t <= b]
            gaps += [y - x for x, y in zip(inside, inside[1:])]
        stat("gap between frames while moving", gaps)
        print(f"frames over 50 ms: {sum(g > 50 for g in gaps)}, "
              f"over 100 ms: {sum(g > 100 for g in gaps)} of {len(gaps)}")
    if len(sys.argv) > 2:
        fr = [(t, int(d[1]) / 1000.0) for t, _, d in rows(sys.argv[2])]
        if len(fr) > 2:
            wall = fr[-1][0] - fr[0][0]
            print(f"guest clock runs at {(fr[-1][1] - fr[0][1]) / wall:.2f}x "
                  f"the wall clock over {wall / 1000:.0f} s")
            stalls = [(b[0] - a[0]) for a, b in zip(fr, fr[1:])
                      if b[0] - a[0] > 50 and (b[1] - a[1]) < 0.25 * (b[0] - a[0])]
            print(f"stalls of QEMU (over 50 ms, guest clock hardly moved): "
                  f"{len(stalls)}")


main()
