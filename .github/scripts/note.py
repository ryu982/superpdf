"""Shows something on the run's page: note.py TITLE < text, or note.py PICTURE.jpg (as base64, in parts)"""
import base64
import sys

title = sys.argv[1]
if title.endswith(".jpg"):
    data = base64.b64encode(open(title, "rb").read()).decode()
    for i in range(0, min(len(data), 39000), 3900):
        print(f"::notice title={title} {i // 3900}::{data[i:i + 3900]}")
else:
    text = sys.stdin.buffer.read().decode("utf-8", "replace").replace("\r", "").strip()[-3500:]
    print(f"::notice title={title}::" + text.replace("%", "%25").replace("\n", "%0A"))
