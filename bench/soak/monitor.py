"""RSS and PostgreSQL monitoring for the TachyonCMS soak harness, standard-library only.

PostgreSQL is queried through a small implementation of the PostgreSQL v3 wire
protocol rather than psql or a third-party driver. That keeps the harness free
of pip dependencies and lets the self-test hold real connections open directly
from Python. Only password authentication (cleartext, MD5 and SCRAM-SHA-256)
over a TCP connection is supported; SSL and Unix sockets are not.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import os
import socket
import struct
from dataclasses import dataclass
from urllib.parse import parse_qs, unquote, urlsplit


class MonitorError(RuntimeError):
    pass


class ServerExited(MonitorError):
    pass


class PgError(MonitorError):
    def __init__(self, message: str, code: str | None = None):
        super().__init__(message)
        self.code = code


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    chunks: list[bytes] = []
    remaining = n
    while remaining:
        chunk = sock.recv(remaining)
        if not chunk:
            raise ConnectionError("PostgreSQL closed the connection")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _parse_error(payload: bytes) -> PgError:
    fields: dict[str, str] = {}
    i = 0
    while i < len(payload) and payload[i] != 0:
        kind = chr(payload[i])
        i += 1
        end = payload.find(b"\x00", i)
        if end < 0:
            break
        fields[kind] = payload[i:end].decode("utf-8", "replace")
        i = end + 1
    message = fields.get("M", "PostgreSQL error")
    code = fields.get("C")
    return PgError(message, code)


def _parse_data_row(payload: bytes) -> list[str | None]:
    if len(payload) < 2:
        return []
    count = struct.unpack("!H", payload[:2])[0]
    offset = 2
    out: list[str | None] = []
    for _ in range(count):
        if offset + 4 > len(payload):
            break
        length = struct.unpack("!i", payload[offset : offset + 4])[0]
        offset += 4
        if length < 0:
            out.append(None)
        else:
            out.append(payload[offset : offset + length].decode("utf-8", "replace"))
            offset += length
    return out


class PgConnection:
    """A minimal PostgreSQL connection, enough for monitoring and self-tests."""

    def __init__(self, sock: socket.socket, user: str, password: str):
        self._sock = sock
        self._user = user
        self._password = password
        self._closed = False
        self._nonce = ""
        self._client_first_bare = ""
        self._server_first = ""
        self._auth_message = ""
        self._salted_password = b""

    @classmethod
    def connect(
        cls,
        database_url: str,
        *,
        application_name: str = "tachyon-soak",
        timeout: float = 10.0,
    ) -> "PgConnection":
        parsed = urlsplit(database_url)
        if parsed.scheme not in ("postgres", "postgresql"):
            raise MonitorError("database URL must start with postgres:// or postgresql://")
        query = parse_qs(parsed.query)
        sslmode = (query.get("sslmode") or [""])[0]
        if sslmode not in ("", "disable", "allow", "prefer"):
            raise MonitorError(
                "this harness only supports plain TCP PostgreSQL; sslmode require/verify is not supported"
            )
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 5432
        user = unquote(parsed.username or "")
        password = unquote(parsed.password or "")
        database = unquote(parsed.path.lstrip("/")) or user
        if not user:
            raise MonitorError("database URL has no user")
        sock = socket.create_connection((host, port), timeout=timeout)
        sock.settimeout(timeout)
        conn = cls(sock, user, password)
        try:
            conn._startup(user, database, application_name)
        except Exception:
            conn.close()
            raise
        return conn

    def _send_startup(self, user: str, database: str, application_name: str) -> None:
        params = (
            b"user\x00"
            + user.encode()
            + b"\x00database\x00"
            + database.encode()
            + b"\x00application_name\x00"
            + application_name.encode()
            + b"\x00client_encoding\x00UTF8\x00\x00"
        )
        payload = struct.pack("!I", 196608) + params
        self._sock.sendall(struct.pack("!I", len(payload) + 4) + payload)

    def _send(self, kind: bytes, payload: bytes) -> None:
        self._sock.sendall(kind + struct.pack("!I", len(payload) + 4) + payload)

    def _read(self) -> tuple[bytes, bytes]:
        kind = _recv_exact(self._sock, 1)
        length = struct.unpack("!I", _recv_exact(self._sock, 4))[0]
        if length < 4:
            raise ConnectionError("invalid PostgreSQL message length")
        payload = _recv_exact(self._sock, length - 4)
        return kind, payload

    def _startup(self, user: str, database: str, application_name: str) -> None:
        self._send_startup(user, database, application_name)
        while True:
            kind, payload = self._read()
            if kind == b"R":
                self._authenticate(payload)
            elif kind == b"E":
                raise _parse_error(payload)
            elif kind == b"Z":
                return
            # ParameterStatus, BackendKeyData, NoticeResponse: nothing needed here.

    def _authenticate(self, payload: bytes) -> None:
        code = struct.unpack("!i", payload[:4])[0]
        if code == 0:  # AuthenticationOk
            return
        if code == 3:  # cleartext password
            self._send(b"p", self._password.encode() + b"\x00")
            return
        if code == 5:  # MD5
            salt = payload[4:8]
            inner = hashlib.md5(
                (self._password + self._user).encode()
            ).hexdigest()
            outer = hashlib.md5(inner.encode() + salt).hexdigest()
            self._send(b"p", b"md5" + outer.encode())
            return
        if code == 10:  # SASL initial
            mechanisms = [m for m in payload[4:].split(b"\x00") if m]
            if b"SCRAM-SHA-256" not in mechanisms:
                raise PgError("server did not offer SCRAM-SHA-256")
            nonce = base64.b64encode(os.urandom(18)).decode("ascii")
            self._nonce = nonce
            self._client_first_bare = f"n=,r={nonce}"
            first = "n,," + self._client_first_bare
            data = b"SCRAM-SHA-256\x00" + struct.pack("!I", len(first)) + first.encode()
            self._send(b"p", data)
            return
        if code == 11:  # SASL continue
            server_first = payload[4:].decode("utf-8")
            self._server_first = server_first
            attrs = _scram_attrs(server_first)
            nonce = attrs.get("r", "")
            if not nonce.startswith(self._nonce):
                raise PgError("SCRAM server nonce does not extend the client nonce")
            salt = base64.b64decode(attrs["s"])
            iterations = int(attrs["i"])
            salted = hashlib.pbkdf2_hmac(
                "sha256", self._password.encode(), salt, iterations
            )
            self._salted_password = salted
            client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
            stored_key = hashlib.sha256(client_key).digest()
            client_final_without_proof = f"c=biws,r={nonce}"
            auth_message = (
                f"{self._client_first_bare},{server_first},{client_final_without_proof}"
            )
            self._auth_message = auth_message
            client_signature = hmac.new(
                stored_key, auth_message.encode(), hashlib.sha256
            ).digest()
            proof = bytes(a ^ b for a, b in zip(client_key, client_signature))
            final = (
                client_final_without_proof
                + ",p="
                + base64.b64encode(proof).decode("ascii")
            )
            self._send(b"p", final.encode())
            return
        if code == 12:  # SASL final
            server_final = payload[4:].decode("utf-8")
            attrs = _scram_attrs(server_final)
            if "v" not in attrs:
                raise PgError("SCRAM server final has no verifier")
            server_key = hmac.new(
                self._salted_password, b"Server Key", hashlib.sha256
            ).digest()
            expected = hmac.new(
                server_key, self._auth_message.encode(), hashlib.sha256
            ).digest()
            got = base64.b64decode(attrs["v"])
            if not hmac.compare_digest(expected, got):
                raise PgError("SCRAM server signature did not verify")
            return
        raise PgError(f"unsupported PostgreSQL authentication method {code}")

    def execute(self, sql: str) -> list[list[str | None]]:
        if self._closed:
            raise MonitorError("PostgreSQL connection is closed")
        self._send(b"Q", sql.encode("utf-8") + b"\x00")
        rows: list[list[str | None]] = []
        error: PgError | None = None
        while True:
            kind, payload = self._read()
            if kind == b"D":
                rows.append(_parse_data_row(payload))
            elif kind == b"E":
                error = _parse_error(payload)
            elif kind == b"Z":
                break
            # RowDescription, CommandComplete, NoticeResponse, etc. need no action.
        if error is not None:
            raise error
        return rows

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            self._send(b"X", b"")
        except OSError:
            pass
        try:
            self._sock.close()
        except OSError:
            pass

    def __enter__(self) -> "PgConnection":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()


def _scram_attrs(text: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for part in text.split(","):
        if "=" in part:
            key, value = part.split("=", 1)
            out[key] = value
    return out


CONNECTION_SQL = """
SELECT
  count(*)::text,
  count(*) FILTER (WHERE state = 'active')::text,
  count(*) FILTER (WHERE state = 'idle')::text,
  count(*) FILTER (WHERE state LIKE 'idle in transaction%')::text
FROM pg_stat_activity
WHERE datname = current_database()
  AND pid <> pg_backend_pid()
""".strip()


def query_connection_counts(conn: PgConnection) -> dict[str, int]:
    rows = conn.execute(CONNECTION_SQL)
    if not rows or len(rows[0]) < 4:
        raise MonitorError("pg_stat_activity query returned no usable row")
    total, active, idle, idle_in_tx = (int(value or 0) for value in rows[0][:4])
    return {
        "pg_total": total,
        "pg_active": active,
        "pg_idle": idle,
        "pg_idle_in_tx": idle_in_tx,
    }


def read_rss_kib(pid: int) -> int:
    path = f"/proc/{pid}/status"
    try:
        with open(path, encoding="ascii", errors="replace") as handle:
            for line in handle:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except FileNotFoundError as exc:
        raise ServerExited(f"server process {pid} is gone") from exc
    except OSError as exc:
        raise MonitorError(f"could not read {path}: {exc}") from exc
    raise MonitorError(f"{path} has no VmRSS field")


@dataclass
class MonitorSample:
    rss_kib: int
    pg_total: int
    pg_active: int
    pg_idle: int
    pg_idle_in_tx: int


class Monitor:
    """Reads the server's RSS and PostgreSQL's connection counters."""

    def __init__(self, pid: int, database_url: str, *, timeout: float = 10.0):
        self.pid = pid
        self.database_url = database_url
        self.timeout = timeout
        self._pg: PgConnection | None = None

    def _connection(self) -> PgConnection:
        if self._pg is None:
            self._pg = PgConnection.connect(
                self.database_url,
                application_name="tachyon-soak-monitor",
                timeout=self.timeout,
            )
        return self._pg

    def sample(self) -> MonitorSample:
        rss = read_rss_kib(self.pid)
        try:
            counts = query_connection_counts(self._connection())
        except (PgError, OSError, ConnectionError):
            # One stale monitor connection is recoverable; a second failure is not.
            if self._pg is not None:
                self._pg.close()
                self._pg = None
            counts = query_connection_counts(self._connection())
        return MonitorSample(
            rss_kib=rss,
            pg_total=counts["pg_total"],
            pg_active=counts["pg_active"],
            pg_idle=counts["pg_idle"],
            pg_idle_in_tx=counts["pg_idle_in_tx"],
        )

    def close(self) -> None:
        if self._pg is not None:
            self._pg.close()
            self._pg = None

    def __enter__(self) -> "Monitor":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()
