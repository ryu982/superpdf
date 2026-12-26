"""Shows what comes in on the run's page: note.py TITLE < text"""
import sys

text = sys.stdin.buffer.read().decode("utf-8", "replace").replace("\r", "").strip()[-3500:]
print(f"::notice title={sys.argv[1]}::" + text.replace("%", "%25").replace("\n", "%0A"))
