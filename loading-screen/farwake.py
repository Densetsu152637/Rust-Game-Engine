"""Bake the optional Farwake intro into a game's packaging input."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path, help="game directory containing project.json")
    parser.add_argument("--scene", default="ocean", help="ocean, ocean-reuse, mountain or a trusted WGSL file")
    parser.add_argument("--size", default="1920x1080")
    parser.add_argument("--fps", choices=("30", "120"), default="30")
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--nvenc", action="store_true")
    parser.add_argument("--replace", action="store_true")
    args = parser.parse_args()
    game = args.project.resolve(strict=True)
    if not (game / "project.json").is_file():
        parser.error("expected project.json in the project directory")
    try:
        w, h = map(int, args.size.split("x"))
    except ValueError:
        parser.error("use WIDTHxHEIGHT")
    if not (0 < h <= w <= 4096 and w * h <= 8388608 and w % 2 == h % 2 == 0):
        parser.error("choose even landscape dimensions within the video decoder limits")
    scene = args.scene
    if scene not in ("ocean", "ocean-reuse", "mountain"):
        scene = str(Path(scene).resolve(strict=True))
    dest = game / "branding"
    if dest.is_symlink() or dest.resolve().parent != game:
        parser.error("branding must be a local directory")
    dest.mkdir(exist_ok=True)
    output = dest / "farwake.mp4"
    if output.exists() and not args.replace:
        parser.error("intro exists, use --replace to rebake")
    renderer = ["cargo", "run", "--locked", "-q", "-p", "engine-render-wgpu",
                "--example", "farwake", "--", "0", "1200", scene, str(w), str(h), args.fps]
    codec = (["h264_nvenc", "-preset", "p6", "-rc", "vbr", "-cq", "15", "-b:v", "48M",
              "-maxrate", "80M", "-bufsize", "96M", "-bf", "3"] if args.nvenc else
             ["libx264", "-preset", "medium", "-crf", "16"])
    with tempfile.TemporaryDirectory(dir=dest) as temp:
        movie = Path(temp) / "intro.mp4"
        encoder = [args.ffmpeg, "-nostdin", "-v", "error", "-f", "rawvideo",
                   "-pixel_format", "rgba", "-video_size", f"{w}x{h}", "-framerate", args.fps,
                   "-i", "pipe:0", "-an", "-vf", "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
                   "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
                   "-c:v", *codec, "-g", args.fps, "-movflags", "+faststart", str(movie)]
        with subprocess.Popen(renderer, cwd=Path(__file__).resolve().parents[1],
                              stdout=subprocess.PIPE) as render:
            try:
                subprocess.run(encoder, stdin=render.stdout, check=True)
            finally:
                render.stdout.close()
            if render.wait():
                raise SystemExit("Farwake render failed")
        if args.replace:
            os.replace(movie, output)
        else:
            if os.name == 'nt':
                os.rename(movie, output)
            else:
                os.link(movie, output)
    print(output, output.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
