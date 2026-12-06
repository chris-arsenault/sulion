"""Read structured files in the agent's workspace."""

import argparse
from contextlib import closing
import itertools
import json
from pathlib import Path
import sqlite3
import sys
import tarfile
import zipfile


def pointer(value, path):
    if not path:
        return value
    if not path.startswith("/"):
        raise ValueError("expected a JSON Pointer starting with /")
    for field in path[1:].split("/"):
        field = field.replace("~1", "/").replace("~0", "~")
        if isinstance(value, list):
            if not field.isascii() or not field.isdecimal():
                raise ValueError(f"expected an array index at {field!r}")
            value = value[int(field)]
        elif isinstance(value, dict):
            value = value[field]
        else:
            raise ValueError(f"cannot select {field!r} from a scalar")
    return value


def page(rows, args):
    batch = list(itertools.islice(rows, args.offset, args.offset + args.limit + 1))
    more = len(batch) > args.limit
    return {
        "items": batch[: args.limit],
        "truncated": more,
        "next_offset": args.offset + args.limit if more else None,
    }


def read_stream(stream, name, args):
    suffix = Path(name).suffix.lower()
    if suffix in (".jsonl", ".ndjson"):
        return page(
            (
                pointer(json.loads(line), args.pointer)
                for line in stream
                if line.strip()
            ),
            args,
        )
    if suffix == ".json":
        value = pointer(json.load(stream), args.pointer)
        if isinstance(value, list):
            return page(value, args)
        if isinstance(value, dict):
            entries = list(value.items())
            batch = entries[args.offset : args.offset + args.limit + 1]
            more = len(batch) > args.limit
            return {
                "value": dict(batch[: args.limit]),
                "truncated": more,
                "next_offset": args.offset + args.limit if more else None,
            }
        return {"value": value, "truncated": False}
    if args.pointer:
        raise ValueError("JSON Pointer selection requires JSON or JSONL")
    return page((line.decode("utf-8").rstrip("\r\n") for line in stream), args)


def sql_identifier(name):
    return '"' + name.replace('"', '""') + '"'


def read_sqlite(path, args):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as connection:
        connection.row_factory = sqlite3.Row
        connection.execute("PRAGMA trusted_schema=OFF")
        if not args.table:
            if args.where or args.schema:
                raise ValueError("--where and --schema require --table")
            return page(
                (
                    row[0]
                    for row in connection.execute(
                        "SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name"
                    )
                ),
                args,
            )
        if not connection.execute(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?", (args.table,)
        ).fetchone():
            raise ValueError(
                f"unknown table {args.table!r}, omit --table to list tables"
            )
        columns = [
            dict(row)
            for row in connection.execute(
                "SELECT * FROM pragma_table_info(?)", (args.table,)
            )
        ]
        if args.schema:
            return {"columns": columns, "truncated": False}
        query = "SELECT * FROM " + sql_identifier(args.table)
        params = []
        clauses = []
        names = [column["name"] for column in columns]
        for condition in args.where:
            field, sep, value = condition.partition("=")
            if not sep or field not in names:
                raise ValueError(
                    f"expected FIELD=VALUE using one of {', '.join(names)}"
                )
            clauses.append(sql_identifier(field) + " = ?")
            params.append(value)
        if clauses:
            query += " WHERE " + " AND ".join(clauses)
        rows = connection.execute(query, params)
        return page(
            (
                {
                    k: ({"hex": v.hex()} if isinstance(v, bytes) else v)
                    for k, v in dict(row).items()
                }
                for row in rows
            ),
            args,
        )


def inspect(path, args):
    if path.suffix.lower() in (".sqlite", ".sqlite3", ".db"):
        if args.member or args.pointer:
            raise ValueError("use --table for SQLite files")
        return read_sqlite(path, args)
    if args.table or args.where or args.schema:
        raise ValueError("table selectors require SQLite")
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as archive:
            if args.member:
                with archive.open(args.member) as stream:
                    return read_stream(stream, args.member, args)
            if args.pointer:
                raise ValueError("select an archive --member before using --pointer")
            return page(
                (item.filename for item in archive.infolist() if not item.is_dir()),
                args,
            )
    if tarfile.is_tarfile(path):
        with tarfile.open(path) as archive:
            if args.member:
                item = archive.getmember(args.member)
                if not item.isfile():
                    raise ValueError("expected a regular archive member")
                with archive.extractfile(item) as stream:
                    return read_stream(stream, args.member, args)
            if args.pointer:
                raise ValueError("select an archive --member before using --pointer")
            return page((item.name for item in archive if item.isfile()), args)
    if args.member:
        raise ValueError("--member requires a ZIP or tar archive")
    with path.open("rb") as stream:
        return read_stream(stream, path.name, args)


def main(argv):
    parser = argparse.ArgumentParser(prog="sulion artifact", description=__doc__)
    parser.add_argument("path")
    parser.add_argument("--member", help="open this ZIP or tar member")
    parser.add_argument(
        "--pointer", default="", help="JSON Pointer, applied per record for JSONL"
    )
    parser.add_argument("--table", help="read a SQLite table")
    parser.add_argument(
        "--schema", action="store_true", help="list columns for the selected table"
    )
    parser.add_argument("--where", action="append", default=[], metavar="FIELD=VALUE")
    parser.add_argument("--offset", type=int, default=0)
    parser.add_argument("--limit", type=int, default=25)
    args = parser.parse_args(argv)
    if args.offset < 0 or args.limit < 1:
        parser.error("--offset must be nonnegative and --limit must be positive")
    try:
        path = Path(args.path).resolve(strict=True)
        if not path.is_file():
            raise ValueError("expected a regular file")
        result = inspect(path, args)
        print(json.dumps({**vars(args), **result}, ensure_ascii=False, indent=2))
    except (
        ValueError,
        OSError,
        sqlite3.Error,
        IndexError,
        KeyError,
        zipfile.BadZipFile,
        tarfile.TarError,
    ) as exc:
        parser.exit(1, f"sulion artifact: {exc}\n")


if __name__ == "__main__":
    main(sys.argv[1:])
