#!/usr/bin/env python3
"""A stand-in usbmuxd for test_macos_app.sh: one trusted iPhone on a cable whose app's port leads to a server on this computer."""
import argparse
import plistlib
import socket
import struct
import threading

UDID = "00008101-000A1B2C3D4E0001"
LOCKDOWN = 62078


def read(sock, length):
    data = b""
    while len(data) < length:
        part = sock.recv(length - len(data))
        if not part:
            raise EOFError
        data += part
    return data


def reply(sock, body):
    data = plistlib.dumps(body)
    sock.sendall(struct.pack("<IIII", 16 + len(data), 1, 8, 1) + data)


def forward(source, sink):
    try:
        while part := source.recv(65536):
            sink.sendall(part)
    except OSError:
        pass
    for sock in (source, sink):
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


DEVICE = {"DeviceID": 1, "MessageType": "Attached", "Properties": {"ConnectionType": "USB", "DeviceID": 1, "SerialNumber": UDID}}


def serve(sock, app_port):
    try:
        header = read(sock, 16)
        request = plistlib.loads(read(sock, struct.unpack("<I", header[:4])[0] - 16))
        kind = request["MessageType"]
        print(kind, request.get("PortNumber", ""), flush=True)
        if kind == "ListDevices":
            reply(sock, {"DeviceList": [DEVICE]})
        elif kind == "Listen":
            reply(sock, {"MessageType": "Result", "Number": 0})
            reply(sock, DEVICE)
            sock.recv(1)
        elif kind == "ReadPairRecord":
            reply(sock, {"PairRecordData": b"\0\1\2\3"})
        elif kind == "Connect":
            port = socket.ntohs(request["PortNumber"])
            if port == LOCKDOWN:
                reply(sock, {"MessageType": "Result", "Number": 0})
                read(sock, struct.unpack(">I", read(sock, 4))[0])
                name = plistlib.dumps({"Request": "GetValue", "Value": "Test iPhone"})
                sock.sendall(struct.pack(">I", len(name)) + name)
            elif port == app_port:
                phone = socket.create_connection(("127.0.0.1", app_port))
                reply(sock, {"MessageType": "Result", "Number": 0})
                threading.Thread(target=forward, args=(phone, sock), daemon=True).start()
                forward(sock, phone)
            else:
                # Nothing listens on the phone's other ports
                reply(sock, {"MessageType": "Result", "Number": 3})
    except (EOFError, OSError):
        pass
    finally:
        sock.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True, help="where to listen on 127.0.0.1")
    parser.add_argument("--phone-port", type=int, default=9979, help="the app's port, on the phone and on this computer")
    args = parser.parse_args()
    server = socket.create_server(("127.0.0.1", args.port))
    while True:
        sock, _ = server.accept()
        threading.Thread(target=serve, args=(sock, args.phone_port), daemon=True).start()


if __name__ == "__main__":
    main()
