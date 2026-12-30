import base64
import hashlib
import json
import os
import stat
from pathlib import Path
import sys
import tempfile


def default_directory():
    directory = Path.cwd()
    computer = Path("/computer")
    try:
        home = Path.home()
    except RuntimeError:
        home = None
    if directory in (Path("/"), home) and computer.is_dir():
        return computer
    return directory


def source_path(name):
    path = Path(name)
    if path.is_absolute():
        return path
    candidate = default_directory() / path
    return candidate if candidate.is_file() else path


def transfer(operation):
    action = operation["action"]
    if action in ("stat", "read"):
        path = source_path(operation["path"])
        if not path.is_file():
            raise ValueError("source must be a regular file")
        with path.open("rb") as source:
            metadata = os.fstat(source.fileno())
            if not stat.S_ISREG(metadata.st_mode):
                raise ValueError("source must be a regular file")
            if action == "stat":
                checksum = hashlib.sha256()
                for chunk in iter(lambda: source.read(65536), b""):
                    checksum.update(chunk)
                return {"size": metadata.st_size, "sha256": checksum.hexdigest(), "mode": metadata.st_mode & 0o777}
            count = operation["count"]
            offset = operation["offset"]
            if not 0 < count <= 8192 or offset < 0:
                raise ValueError("invalid download range")
            if metadata.st_size != operation["size"]:
                raise ValueError("remote file changed during copy")
            source.seek(offset)
            return {"data": base64.b64encode(source.read(count)).decode("ascii")}
    if action == "begin":
        name = operation["name"]
        if name in ("", ".", "..") or Path(name).name != name:
            raise ValueError("invalid destination filename")
        directory = default_directory()
        descriptor, temporary = tempfile.mkstemp(prefix=".magic-cp-", dir=directory)
        os.close(descriptor)
        return {"temporary": temporary, "destination": str(directory / name)}

    temporary = Path(operation["temporary"])
    if action == "write":
        data = base64.b64decode(operation["data"], validate=True)
        with temporary.open("r+b") as output:
            output.seek(0, os.SEEK_END)
            if output.tell() != operation["offset"]:
                raise ValueError("upload offset differs from acknowledged data")
            output.write(data)
        return {"offset": operation["offset"] + len(data)}
    if action == "commit":
        checksum = hashlib.sha256()
        with temporary.open("rb") as source:
            if os.fstat(source.fileno()).st_size != operation["size"]:
                raise ValueError("uploaded file size differs")
            for chunk in iter(lambda: source.read(65536), b""):
                checksum.update(chunk)
        if checksum.hexdigest() != operation["sha256"]:
            raise ValueError("uploaded file checksum differs")
        os.chmod(temporary, operation["mode"] & 0o777)
        os.replace(temporary, operation["destination"])
        return {"copied": True}
    if action == "abort":
        temporary.unlink(missing_ok=True)
        return {"removed": True}
    raise ValueError("unknown upload operation")


if __name__ == "__main__":
    print(json.dumps(transfer(json.loads(sys.argv[1]))))
